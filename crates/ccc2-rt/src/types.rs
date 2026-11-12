use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunRequest {
    pub argv: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    pub no_parent: bool,
    pub no_notify: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

/// claude などのプログラムが OSC 7501 で報告した状態。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TerminalInfo {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    /// `live` / `finished`
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub waiting_for_person: Option<bool>,
}

impl TerminalInfo {
    pub fn is_live(&self) -> bool {
        self.state == "live"
    }

    /// 名前があれば名前、無ければ address。
    pub fn key(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.address.clone())
    }
}

/// 実行基盤からのイベント（ccc2 が使うものだけを区別する）。
#[derive(Debug, Clone)]
pub enum Event {
    /// 端末が増えた・置き換わった（再接続後のスナップショットを含む）
    Created {
        terminal: String,
        info: TerminalInfo,
    },
    Removed {
        terminal: String,
    },
    /// 状態報告が変わった
    Status {
        terminal: String,
        status: Option<Status>,
    },
    /// プログラムが終わった
    Finished {
        terminal: String,
        exit_code: Option<i32>,
        reason: Option<String>,
    },
    /// 取りこぼした。状態を読み直す必要がある
    Missed,
    Heartbeat,
    Other {
        kind: String,
        terminal: Option<String>,
        data: Value,
    },
}

impl Event {
    pub fn from_params(p: &Value) -> Event {
        let kind = p["type"].as_str().unwrap_or("").to_string();
        let terminal = p["terminal"].as_str().map(str::to_string);
        let data = p.get("data").cloned().unwrap_or(Value::Null);
        let t = || terminal.clone().unwrap_or_default();
        match kind.as_str() {
            "created" => Event::Created {
                terminal: t(),
                info: serde_json::from_value(data.clone()).unwrap_or_default(),
            },
            "removed" => Event::Removed { terminal: t() },
            "status" => Event::Status {
                terminal: t(),
                status: data
                    .get("status")
                    .and_then(|s| serde_json::from_value(s.clone()).ok()),
            },
            "finished" => Event::Finished {
                terminal: t(),
                exit_code: data
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .map(|c| c as i32),
                reason: data
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
            "missed" => Event::Missed,
            "heartbeat" => Event::Heartbeat,
            _ => Event::Other {
                kind,
                terminal,
                data,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_status_event() {
        let e = Event::from_params(&json!({
            "seq": 10, "terminal": "t2", "type": "status",
            "data": {"records": {}, "reported": true,
                     "status": {"app": "claude-code", "kind": "permission", "msg": "approve Write", "state": "blocked"}}
        }));
        match e {
            Event::Status {
                terminal,
                status: Some(s),
            } => {
                assert_eq!(terminal, "t2");
                assert_eq!(s.state, "blocked");
                assert_eq!(s.kind.as_deref(), Some("permission"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn run_request_omits_empty_fields() {
        let r = RunRequest {
            argv: vec!["claude".into()],
            no_parent: true,
            ..Default::default()
        };
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("env").is_none());
        assert_eq!(v["no_parent"], true);
    }
}

/// 人間の打鍵 1 つ（`terminal.type` の要素）。JSON では `{"key": "enter"}` / `{"text": "あ"}` / `{"paste": "…"}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Typed {
    /// キーの名前（`enter` / `shift+tab` / `ctrl+c` / `up` など。`terminal.keys` と同じ）
    Key(String),
    /// 打った文字（日本語入力で確定した文字を含む）
    Text(String),
    /// 貼り付け（claude が求めていればブラケットペーストになる）
    Paste(String),
}

/// 端末のカーソル（`terminal.read` に `cursor: true` を付けたときに返る）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenCursor {
    /// 読んだ文字の中の行（0 から）。文字の下の空いた行にいるときは、文字の行数以上になる
    pub line: usize,
    /// その行の中の桁（端末の升目。全角は 2 升。折り返しはつないだ行で数えるので、画面の幅を超えることがある）
    pub col: usize,
    /// claude が隠していれば false（DEC mode 25）
    pub visible: bool,
}

/// 画面を描くために読んだもの（`Client::read_screen`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenRead {
    pub text: String,
    pub cursor: Option<ScreenCursor>,
    /// `text` と同じ行に、SGR（反転・太字・色など）のエスケープを付けたもの
    pub styled: Option<String>,
    /// claude の画面を上へ送って履歴を読んだ（`how: "stitched"`。`stitch: false` を知らない古い実行基盤）
    pub stitched: bool,
}
