//! MCP の gateway に載せるサーバー（段階 ②・③。docs/ccc2-mcp-gateway.md）。
//!
//! - 載せるのは `http`・`sse`・`stdio` のサーバー: 束に入る plugin の同梱の MCP と、profile/mcp.json（plugin に属さないもの。D6）。
//!   それ以外の種類（`ws` など）は元の定義のまま（claude が直接つなぐ）
//! - 写しの `.mcp.json` の載せるサーバーは、同じサーバー名で gateway の URL（http）を指す（4.3 の形）。
//!   stdio は gateway が子のプロセスとして起動し、sse は gateway が先へつなぐ
//! - profile/mcp.json の載せるサーバーは ccc2 のアカウントの plugin（`ccc2-<ID>`）の `.mcp.json` に並べ、
//!   `--mcp-config` には載せないものだけを渡す（道具の名前は `mcp__plugin_ccc2-<ID>_<サーバー>__*` になる）
//! - URL・見出しの値（`${CCC2_GW_PORT}`・`${CCC2_GW_KEY}`・`${CCC2_AGENT}`・`${CCC2_AGENT_CWD}`）は `ccc2 exec` が起動の瞬間に環境変数で渡す

use super::Agent;
use super::bundle::{Picked, pick};
use super::inspect::{mcp_definitions, read_json};
use crate::Level;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// gateway に載せるサーバー 1 つ（定義は展開する前のまま。展開は gateway が起動のときに行う）。
#[derive(Debug, Clone, PartialEq)]
pub struct GwServer {
    /// plugin の名前（plugin.json の name。profile/mcp.json のものは `ccc2-<ID>`）
    pub plugin: String,
    pub server: String,
    pub def: Value,
    /// `${CLAUDE_PLUGIN_ROOT}` に入れる元の本体の場所（profile/mcp.json のものは None）
    pub root: Option<PathBuf>,
}

/// サーバーの種類（`http`・`sse`・`stdio`・その他）。`type` が無ければ `command` があれば stdio、`url` だけなら http とみなす。
pub fn kind_of(def: &Value) -> &str {
    match def.get("type").and_then(Value::as_str) {
        Some(t) => t,
        None if def.get("command").is_some() => "stdio",
        None if def.get("url").is_some() => "http",
        None => "",
    }
}

/// gateway に載せる種類か（http・sse・stdio）。
pub fn is_gateway_kind(def: &Value) -> bool {
    matches!(kind_of(def), "http" | "sse" | "stdio")
}

/// ccc2 のアカウントの plugin の名前（`ccc2-<ID>`。英小文字・数字・`-` だけにする）。
pub fn account_plugin(account_id: &str) -> String {
    let id: String = account_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!("ccc2-{}", id.trim_matches('-'))
}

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

/// gateway の URL のパス（ccc2-gateway の `route` と同じ形）。
pub fn route(account_id: &str, plugin: &str, server: &str) -> String {
    format!(
        "/a/{}/p/{}/s/{}",
        enc_segment(account_id),
        enc_segment(plugin),
        enc_segment(server)
    )
}

/// 写しの `.mcp.json` に書く、gateway 向けの定義（4.3）。
pub fn gateway_def(account_id: &str, plugin: &str, server: &str) -> Value {
    json!({
        "type": "http",
        "url": format!("http://127.0.0.1:${{CCC2_GW_PORT}}{}", route(account_id, plugin, server)),
        "headers": {
            "Authorization": "Bearer ${CCC2_GW_KEY}",
            "X-Ccc2-Agent": "${CCC2_AGENT}",
            // エージェントの作業ディレクトリ（符号化した絶対パス。セッションごとの stdio の子をここで起動する。無ければ空）
            "X-Ccc2-Cwd": "${CCC2_AGENT_CWD:-}",
        },
    })
}

/// plugin の MCP の定義を gateway 向けにする（http・sse・stdio。ほかは元のまま）。
pub fn to_gateway(account_id: &str, plugin: &str, defs: &Map<String, Value>) -> Map<String, Value> {
    defs.iter()
        .map(|(name, d)| {
            let v = if is_gateway_kind(d) {
                gateway_def(account_id, plugin, name)
            } else {
                d.clone()
            };
            (name.clone(), v)
        })
        .collect()
}

/// profile/mcp.json のサーバー。
pub fn profile_servers(account_dir: &Path) -> Map<String, Value> {
    read_json(&account_dir.join("profile").join("mcp.json"))
        .and_then(|v| v.get("mcpServers").cloned())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// profile/mcp.json のうち gateway に載せないもの（`--mcp-config` に渡す。無ければ None）。
pub fn profile_direct(account_dir: &Path) -> Option<Value> {
    let rest: Map<String, Value> = profile_servers(account_dir)
        .into_iter()
        .filter(|(_, d)| !is_gateway_kind(d))
        .collect();
    (!rest.is_empty()).then(|| json!({ "mcpServers": rest }))
}

/// このアカウントの gateway に載せるサーバー（Main session と Epic Agent の束を合わせたもの。レベルで出せない plugin は入らない）。
pub fn servers_for(
    root: &Path,
    account_dir: &Path,
    level: Level,
    account_id: &str,
) -> Vec<GwServer> {
    let mut out: Vec<GwServer> = vec![];
    for agent in [Agent::Main, Agent::Worker] {
        let Ok((picked, _)) = pick(root, account_dir, level, agent) else {
            continue;
        };
        for Picked {
            name, path, mcp, ..
        } in picked
        {
            if !mcp {
                continue;
            }
            for (server, def) in mcp_definitions(&path) {
                if !is_gateway_kind(&def)
                    || out.iter().any(|s| s.plugin == name && s.server == server)
                {
                    continue;
                }
                out.push(GwServer {
                    plugin: name.clone(),
                    server,
                    def,
                    root: Some(path.clone()),
                });
            }
        }
    }
    let plugin = account_plugin(account_id);
    for (server, def) in profile_servers(account_dir) {
        if is_gateway_kind(&def) {
            out.push(GwServer {
                plugin: plugin.clone(),
                server,
                def,
                root: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_sse_and_stdio_servers_go_through_the_gateway() {
        let mut m = Map::new();
        m.insert("wiki".into(), json!({"type": "http", "url": "https://wiki.example.invalid/mcp", "headers": {"X-Key": "${ACME_KEY}"}}));
        m.insert(
            "events".into(),
            json!({"type": "sse", "url": "https://events.example.invalid/sse"}),
        );
        m.insert(
            "local".into(),
            json!({"command": "acme-local", "args": ["--x"]}),
        );
        m.insert(
            "bare".into(),
            json!({"url": "https://bare.example.invalid/mcp"}),
        );
        m.insert(
            "socket".into(),
            json!({"type": "ws", "url": "wss://ws.example.invalid/mcp"}),
        );
        let g = to_gateway("work", "acme-bridge", &m);
        assert_eq!(
            g["wiki"]["url"],
            "http://127.0.0.1:${CCC2_GW_PORT}/a/work/p/acme-bridge/s/wiki"
        );
        assert_eq!(
            g["wiki"]["headers"]["Authorization"],
            "Bearer ${CCC2_GW_KEY}"
        );
        assert!(
            !g["wiki"].to_string().contains("ACME_KEY"),
            "先の見出しは gateway が付ける（claude には渡さない）"
        );
        assert_eq!(g["bare"]["type"], "http");
        for n in ["events", "local"] {
            assert_eq!(
                g[n],
                gateway_def("work", "acme-bridge", n),
                "{n}: sse・stdio も gateway を指す"
            );
        }
        assert!(!g["local"].to_string().contains("acme-local"));
        assert_eq!(g["socket"], m["socket"], "知らない種類は元のまま");
        assert_eq!(kind_of(&m["local"]), "stdio");
        assert_eq!(kind_of(&json!({"type": "stdio", "command": "x"})), "stdio");
        assert_eq!(account_plugin("Max_Plan"), "ccc2-max-plan");
        assert_eq!(route("work", "p q", "s/1"), "/a/work/p/p%20q/s/s%2F1");
    }
}
