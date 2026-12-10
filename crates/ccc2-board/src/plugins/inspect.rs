//! plugin の本体（ディレクトリ）の中身を読む。入れる前の人間の確認に出すもの（設計 9.2）。
//!
//! - skill・command・agents の名前、hooks の定義の**全文**（任意のコマンドを動かすため）、同梱の MCP の指紋
//! - MCP の見出し（headers）・環境変数（env）は**名前だけ**を持つ（値にトークンが直接書かれていても出さない）

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;

/// 同梱の MCP の 1 つ（指紋。値は持たない）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    /// http / sse / stdio / その他（書かれたまま）
    pub kind: String,
    /// http・sse は URL、stdio はコマンドと引数
    pub target: String,
    /// 見出しの名前（値は持たない）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    /// 環境変数の名前（値は持たない）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
}

impl McpServer {
    pub fn summary(&self) -> String {
        let mut s = format!("{}（{}）{}", self.name, self.kind, self.target);
        if !self.headers.is_empty() {
            s.push_str(&format!(" 見出し: {}", self.headers.join(", ")));
        }
        if !self.env.is_empty() {
            s.push_str(&format!(" 環境変数: {}", self.env.join(", ")));
        }
        s
    }
}

/// plugin の中身。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Contents {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    /// hooks の定義の全文（hooks/hooks.json と plugin.json の hooks。無ければ空）
    #[serde(default)]
    pub hooks: String,
    #[serde(default)]
    pub mcp: Vec<McpServer>,
    /// 依存する plugin（plugin.json の dependencies）
    #[serde(default)]
    pub dependencies: Vec<String>,
}

impl Contents {
    /// 人間の確認に出す文（Markdown）。
    pub fn markdown(&self) -> String {
        let list = |v: &[String]| {
            if v.is_empty() {
                "なし".to_string()
            } else {
                v.join("・")
            }
        };
        let mut s = format!(
            "- 名前: {}（バージョン {}）\n",
            self.name,
            if self.version.is_empty() {
                "不明"
            } else {
                &self.version
            }
        );
        if !self.description.is_empty() {
            s.push_str(&format!("- 説明: {}\n", self.description));
        }
        s.push_str(&format!("- skill: {}\n", list(&self.skills)));
        s.push_str(&format!("- command: {}\n", list(&self.commands)));
        s.push_str(&format!("- agents: {}\n", list(&self.agents)));
        if !self.dependencies.is_empty() {
            s.push_str(&format!(
                "- 依存する plugin: {}\n",
                self.dependencies.join("・")
            ));
        }
        if self.mcp.is_empty() {
            s.push_str("- 同梱の MCP: なし\n");
        } else {
            s.push_str("- 同梱の MCP:\n");
            for m in &self.mcp {
                s.push_str(&format!("  - {}\n", m.summary()));
            }
        }
        if self.hooks.is_empty() {
            s.push_str("- hooks: なし\n");
        } else {
            s.push_str(&format!(
                "- hooks（任意のコマンドを動かします。全文）:\n\n```json\n{}\n```\n",
                self.hooks
            ));
        }
        s
    }
}

impl Contents {
    /// `on-demand`（呼んだときだけ）にできない理由。hooks・MCP・command・agent のどれかがあると効かなくなる。
    pub fn on_demand_blockers(&self) -> Vec<String> {
        let mut v = vec![];
        if !self.hooks.is_empty() {
            v.push("hooks".to_string());
        }
        if !self.mcp.is_empty() {
            v.push("MCP".to_string());
        }
        if !self.commands.is_empty() {
            v.push("command".to_string());
        }
        if !self.agents.is_empty() {
            v.push("agent".to_string());
        }
        v
    }

    /// 新しく入れたときの読み込み方の既定（skill だけなら `on-demand`、ほかは `always`）。
    pub fn default_load(&self) -> super::Load {
        if !self.skills.is_empty() && self.on_demand_blockers().is_empty() {
            super::Load::OnDemand
        } else {
            super::Load::Always
        }
    }

    /// 人間の確認に出す、読み込み方の既定と「呼んだときだけ」にできるかの 1 行。
    pub fn load_note(&self) -> String {
        let d = self.default_load();
        let can = match self.on_demand_blockers() {
            b if b.is_empty() => "「呼んだときだけ」にできます".to_string(),
            b => format!(
                "{} があるので「呼んだときだけ」にはできません",
                b.join("・")
            ),
        };
        format!(
            "- 読み込み方: 既定は{}（{}）。{can}。設定 → plugin でいつでも変えられます\n",
            d.label(),
            d.as_str()
        )
    }
}

pub(crate) fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// plugin の定義（`.claude-plugin/plugin.json`）。無ければ空のオブジェクト。
pub fn manifest(dir: &Path) -> Value {
    read_json(&dir.join(".claude-plugin").join("plugin.json"))
        .unwrap_or_else(|| Value::Object(Map::new()))
}

/// ディレクトリの中の名前（`.md` を外す。skill はディレクトリの名前）。
fn names(dir: &Path, md_only: bool) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') {
                return None;
            }
            if md_only {
                n.strip_suffix(".md").map(str::to_string)
            } else {
                e.path().is_dir().then_some(n)
            }
        })
        .collect();
    v.sort();
    v
}

/// 同梱の MCP のサーバーの定義（`.mcp.json` と plugin.json の `mcpServers` をまとめたもの。名前 → 定義）。
/// plugin.json の `mcpServers` がファイルのパスなら、そのファイルを読む。
pub fn mcp_definitions(dir: &Path) -> Map<String, Value> {
    let mut out = Map::new();
    let mut take = |v: Option<Value>| {
        let Some(v) = v else { return };
        // `{"mcpServers": {...}}` の形と、サーバーを直に並べた形の両方を受ける
        let servers = match v.get("mcpServers") {
            Some(Value::Object(m)) => m.clone(),
            _ => match v {
                Value::Object(m) if !m.contains_key("mcpServers") => m,
                _ => Map::new(),
            },
        };
        for (k, v) in servers {
            out.insert(k, v);
        }
    };
    take(read_json(&dir.join(".mcp.json")));
    match manifest(dir).get("mcpServers") {
        Some(Value::String(p)) => take(read_json(&dir.join(p))),
        Some(v @ Value::Object(_)) => take(Some(v.clone())),
        _ => {}
    }
    out
}

/// サーバーの定義から指紋を作る。
pub fn fingerprint(name: &str, def: &Value) -> McpServer {
    let keys = |k: &str| -> Vec<String> {
        def.get(k)
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    };
    let kind = def
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if def.get("command").is_some() {
                "stdio".into()
            } else {
                "不明".into()
            }
        });
    let target = match def.get("url").and_then(Value::as_str) {
        Some(u) => u.to_string(),
        None => {
            let mut parts: Vec<String> = def
                .get("command")
                .and_then(Value::as_str)
                .map(|c| vec![c.to_string()])
                .unwrap_or_default();
            if let Some(a) = def.get("args").and_then(Value::as_array) {
                parts.extend(a.iter().filter_map(Value::as_str).map(str::to_string));
            }
            parts.join(" ")
        }
    };
    McpServer {
        name: name.to_string(),
        kind,
        target,
        headers: keys("headers"),
        env: keys("env"),
    }
}

/// hooks の定義の全文（hooks/hooks.json と plugin.json の hooks）。
fn hooks_text(dir: &Path, m: &Value) -> String {
    let mut parts = vec![];
    if let Ok(s) = std::fs::read_to_string(dir.join("hooks").join("hooks.json")) {
        parts.push(s.trim().to_string());
    }
    match m.get("hooks") {
        Some(Value::String(p)) if p.trim_start_matches("./") != "hooks/hooks.json" => {
            if let Ok(s) = std::fs::read_to_string(dir.join(p)) {
                parts.push(s.trim().to_string());
            }
        }
        Some(v @ Value::Object(_)) | Some(v @ Value::Array(_)) => {
            parts.push(serde_json::to_string_pretty(v).unwrap_or_default())
        }
        _ => {}
    }
    parts.join("\n\n")
}

/// plugin の本体を読む。plugin.json が無くても、ディレクトリの名前で読む（Claude Code と同じ扱い）。
pub fn inspect(dir: &Path) -> Result<Contents, String> {
    if !dir.is_dir() {
        return Err(format!("{} がありません", dir.display()));
    }
    let m = manifest(dir);
    let s = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let name = match s("name") {
        n if !n.is_empty() => n,
        _ => dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
    };
    let mut mcp: Vec<McpServer> = mcp_definitions(dir)
        .iter()
        .map(|(k, v)| fingerprint(k, v))
        .collect();
    mcp.sort_by(|a, b| a.name.cmp(&b.name));
    let dependencies = match m.get("dependencies") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Object(o) => o.get("name").and_then(Value::as_str).map(str::to_string),
                _ => None,
            })
            .collect(),
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        _ => vec![],
    };
    Ok(Contents {
        name,
        version: s("version"),
        description: s("description"),
        skills: names(&dir.join("skills"), false),
        commands: names(&dir.join("commands"), true),
        agents: names(&dir.join("agents"), true),
        hooks: hooks_text(dir, &m),
        mcp,
        dependencies,
    })
}
