//! MCP の gateway の道具（Main session だけ。docs/ccc2-mcp-gateway.md）。
//!
//! - `mcp_status`: gateway のサーバーごとの接続と認証の状態（`accounts/<ID>/gw/status.json`。値は含まない）
//! - `mcp_auth_request(server, reason)`: 人間にブラウザでの同意を頼む知らせ（macOS の通知・Slack）を出す。
//!   同意そのものは人間が設定の画面のボタンで行う（エージェントは URL もトークンも扱わない）

use crate::Peers;
use crate::tools::tool;
use ccc2_board::{Board, NewNotification, NotifyEvent};
use serde_json::{Value, json};
use std::path::PathBuf;

/// 状態がこれより古ければ、gateway が止まっているかもしれない（gateway は 20 秒ごとに書く）。
const STALE_MS: i64 = 90_000;

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "mcp_status",
            "MCP の gateway（ccc2 が中継する plugin の同梱と profile/mcp.json の http の MCP）のサーバーごとの接続と認証の状態を見る。値（トークン）は含まない。",
            json!({}),
            &[],
        ),
        tool(
            "mcp_auth_request",
            "gateway のサーバーの同意（ブラウザでの OAuth）を人間に頼む知らせを出す。同意は人間が設定 → plugin の MCP の欄のボタンで行う（すぐ戻る）。済むと [ccc] の知らせで届く。",
            json!({
                "server": s("<plugin>/<サーバー>（mcp_status の名前）"),
                "reason": s("同意が要る理由（何に使うか）"),
            }),
            &["server"],
        ),
    ]
}

fn account_dir(p: &Peers) -> PathBuf {
    let id: String =
        p.me.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
    p.root.join("accounts").join(id)
}

fn read_status(p: &Peers) -> Option<Value> {
    let s = std::fs::read_to_string(account_dir(p).join("gw").join("status.json")).ok()?;
    serde_json::from_str(&s).ok()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// サーバー 1 つの一言（ccc2-gateway の ServerStatus::summary と同じ言い方）。
fn summary(s: &Value) -> String {
    let conn = match s["conn"]["state"].as_str().unwrap_or("") {
        "connected" => "つながっています".to_string(),
        "unreachable" => format!(
            "つながりません（{}）",
            s["conn"]["reason"].as_str().unwrap_or("")
        ),
        "unusable" => format!(
            "使えません（{}）",
            s["conn"]["reason"].as_str().unwrap_or("")
        ),
        "removed" => "外しました".to_string(),
        _ => "まだつないでいません".to_string(),
    };
    let auth = match s["auth"]["state"].as_str().unwrap_or("") {
        "not_required" => "・認証なし".to_string(),
        "ok" => "・認証済み".to_string(),
        "needs_consent" => "・同意待ち（人間のブラウザでの同意が要ります）".to_string(),
        "pending" => "・同意の途中（ブラウザでの操作を待っています）".to_string(),
        "refresh_failed" => format!(
            "・トークンの取り直しに失敗（{}）",
            s["auth"]["reason"].as_str().unwrap_or("")
        ),
        _ => String::new(),
    };
    // 知らせを止めたサーバー（人間が意図して同意していない）の同意待ち
    let quiet = if s["quiet"] == true
        && matches!(
            s["auth"]["state"].as_str().unwrap_or(""),
            "needs_consent" | "pending"
        ) {
        "（知らせは止めています）"
    } else {
        ""
    };
    let tools = s["tools"]
        .as_u64()
        .map(|n| format!("・道具 {n}"))
        .unwrap_or_default();
    // stdio: 動いている子のプロセスの数と共有
    let procs = s["processes"]
        .as_u64()
        .map(|n| {
            format!(
                "・プロセス {n}{}",
                if s["shared"] == true {
                    "（共有）"
                } else {
                    ""
                }
            )
        })
        .unwrap_or_default();
    format!("{conn}{auth}{quiet}{tools}{procs}")
}

fn label(s: &Value) -> String {
    format!(
        "{}/{}",
        s["plugin"].as_str().unwrap_or(""),
        s["server"].as_str().unwrap_or("")
    )
}

fn mcp_status(p: &Peers) -> Result<String, String> {
    let Some(st) = read_status(p) else {
        return Ok("MCP の gateway は動いていません（このアカウントで gateway を使う設定でないか、まだ起動していません。設定 → plugin の MCP の欄で入り切りできます）。".into());
    };
    let mut out = String::from("MCP の gateway");
    if now_ms() - st["updated_at"].as_i64().unwrap_or(0) > STALE_MS {
        out.push_str("（状態が古いので、止まっているかもしれません。ccc2 が起動し直します）");
    }
    out.push('\n');
    let servers = st["servers"].as_array().cloned().unwrap_or_default();
    if servers.is_empty() {
        out.push_str("- 中継しているサーバーはありません\n");
    }
    for s in &servers {
        out.push_str(&format!(
            "- {}（{} {}）: {}\n",
            label(s),
            s["kind"].as_str().unwrap_or("http"),
            s["host"].as_str().unwrap_or(""),
            summary(s)
        ));
    }
    out.push_str("同意が要るものは mcp_auth_request で人間に頼めます。道具の名前は mcp__plugin_<plugin>_<サーバー>__<道具> です。");
    if servers.iter().any(|s| s["quiet"] == true) {
        out.push_str("「知らせは止めています」は、人間が設定で同意の知らせを止めたサーバーです（意図して同意していないので、こちらから知らせる必要はありません。人間が使いたいと言えば、mcp_auth_request で頼むか「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と伝えます）。");
    }
    Ok(out)
}

fn auth_request(board: &Board, p: &Peers, args: &Value) -> Result<String, String> {
    let want = args["server"].as_str().unwrap_or("").trim();
    let st = read_status(p).ok_or("MCP の gateway は動いていません")?;
    let servers = st["servers"].as_array().cloned().unwrap_or_default();
    let s = servers
        .iter()
        .find(|s| label(s) == want)
        .ok_or_else(|| {
            format!(
                "gateway に「{want}」はありません（mcp_status の名前を <plugin>/<サーバー> で書いてください）"
            )
        })?;
    match s["auth"]["state"].as_str().unwrap_or("") {
        "needs_consent" | "pending" | "refresh_failed" => {}
        "ok" => {
            return Ok(format!(
                "{want} は認証済みです。やり直すなら、人間に「設定 → plugin の MCP の欄で『認証をやり直す』」を頼んでください。"
            ));
        }
        _ => {
            return Ok(format!(
                "{want} は今は同意を求めていません（{}）。",
                summary(s)
            ));
        }
    }
    board
        .notification_open(
            &NewNotification {
                key: format!("mcp-auth:{want}"),
                event: NotifyEvent::McpAuth,
                epic_id: None,
                bundle_id: None,
                text: format!(
                    "[{}] MCP の同意が要ります（設定 → plugin の MCP の欄）",
                    p.me
                ),
            },
            false,
        )
        .map_err(|e| e.to_string())?;
    let reason = args["reason"].as_str().unwrap_or("").trim();
    Ok(format!(
        "人間に同意を頼む知らせを出しました（{want}{}）。人間に「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と伝えてください。{}",
        if reason.is_empty() {
            String::new()
        } else {
            format!("・理由: {reason}")
        },
        if s["quiet"] == true {
            "このサーバーは同意の知らせを止めているので、済んでも [ccc] の知らせは届きません（mcp_status で確かめてください）。"
        } else {
            "済むと [ccc] の知らせで届きます。"
        }
    ))
}

/// gateway の道具。対象外の名前なら None。
pub fn call(
    board: &Board,
    peers: &Peers,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    match name {
        "mcp_status" => Some(mcp_status(peers)),
        "mcp_auth_request" => Some(auth_request(board, peers, args)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peers(root: &std::path::Path) -> Peers {
        Peers {
            me: "work".into(),
            root: root.to_path_buf(),
        }
    }

    #[test]
    fn status_and_auth_request_read_the_gateway_state_without_values() {
        let t = tempfile::tempdir().unwrap();
        let p = peers(t.path());
        let b = Board::open_in_memory().unwrap();
        assert!(mcp_status(&p).unwrap().contains("動いていません"));
        let st = json!({
            "account": "work", "pid": 1, "port": 1, "started_at": 0, "updated_at": now_ms(),
            "servers": [
                {"plugin": "acme-bridge", "server": "wiki", "host": "https://wiki.example.invalid",
                 "conn": {"state": "unknown"}, "auth": {"state": "needs_consent", "reason": "x"},
                 "tools": 3, "sessions": 0, "calls": 0, "errors": 0},
                {"plugin": "ccc2-work", "server": "notes", "host": "https://notes.example.invalid",
                 "conn": {"state": "connected", "at": 1}, "auth": {"state": "ok", "expires_at": null},
                 "tools": 1, "sessions": 1, "calls": 2, "errors": 0},
                {"plugin": "acme-tools", "server": "acme-local", "kind": "stdio", "host": "node",
                 "conn": {"state": "connected", "at": 1}, "auth": {"state": "not_required"},
                 "tools": 2, "processes": 1, "shared": true, "sessions": 1, "calls": 0, "errors": 0}]
        });
        std::fs::create_dir_all(t.path().join("accounts/work/gw")).unwrap();
        std::fs::write(
            t.path().join("accounts/work/gw/status.json"),
            st.to_string(),
        )
        .unwrap();
        let s = mcp_status(&p).unwrap();
        assert!(
            s.contains(
                "acme-bridge/wiki（http https://wiki.example.invalid）: まだつないでいません・同意待ち"
            ),
            "{s}"
        );
        assert!(s.contains("ccc2-work/notes"), "{s}");
        assert!(
            s.contains("acme-tools/acme-local（stdio node）: つながっています")
                && s.contains("プロセス 1（共有）"),
            "{s}"
        );
        let r = auth_request(
            &b,
            &p,
            &json!({"server": "acme-bridge/wiki", "reason": "wiki を読む"}),
        )
        .unwrap();
        assert!(r.contains("知らせを出しました"), "{r}");
        let open = b.notifications_open().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].event, NotifyEvent::McpAuth);
        assert_eq!(open[0].key, "mcp-auth:acme-bridge/wiki");
        // 2 回目は重ねない
        auth_request(&b, &p, &json!({"server": "acme-bridge/wiki"})).unwrap();
        assert_eq!(b.notifications_open().unwrap().len(), 1);
        assert!(
            auth_request(&b, &p, &json!({"server": "ccc2-work/notes"}))
                .unwrap()
                .contains("認証済み")
        );
        assert!(auth_request(&b, &p, &json!({"server": "x/y"})).is_err());
    }

    /// 同意の知らせを止めたサーバーも、状態（同意待ち・知らせを止めている）を読め、mcp_auth_request で頼める
    #[test]
    fn quiet_servers_are_listed_and_can_still_be_requested() {
        let t = tempfile::tempdir().unwrap();
        let p = peers(t.path());
        let b = Board::open_in_memory().unwrap();
        let st = json!({
            "account": "work", "pid": 1, "port": 1, "started_at": 0, "updated_at": now_ms(),
            "servers": [
                {"plugin": "acme-chat", "server": "chat", "host": "https://chat.example.invalid", "quiet": true,
                 "conn": {"state": "unknown"}, "auth": {"state": "needs_consent", "reason": "x"},
                 "tools": null, "sessions": 0, "calls": 0, "errors": 0}]
        });
        std::fs::create_dir_all(t.path().join("accounts/work/gw")).unwrap();
        std::fs::write(
            t.path().join("accounts/work/gw/status.json"),
            st.to_string(),
        )
        .unwrap();
        let s = mcp_status(&p).unwrap();
        assert!(
            s.contains("acme-chat/chat（http https://chat.example.invalid）: まだつないでいません・同意待ち（人間のブラウザでの同意が要ります）（知らせは止めています）"),
            "{s}"
        );
        assert!(s.contains("設定で同意の知らせを止めた"), "{s}");
        let r = auth_request(&b, &p, &json!({"server": "acme-chat/chat"})).unwrap();
        assert!(
            r.contains("知らせを出しました") && r.contains("届きません"),
            "{r}"
        );
        assert_eq!(b.notifications_open().unwrap().len(), 1);
    }
}
