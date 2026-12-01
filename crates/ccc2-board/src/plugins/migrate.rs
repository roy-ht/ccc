//! `/plugin` で claude 自身に入れていた plugin を ccc2 の管理に移す（段階 ③。設計 10 章・docs/ccc2-plugins.md）。
//!
//! - 候補は profile の settings.json の `enabledPlugins` で有効なもの（人間が `/plugin` で入れたもの）
//! - 移すと（ccc2 の側。crates/ccc2/src/plugins.rs）: 本体を台帳に載せ（このアカウントの claude の本体を写す。ネットワークを使わない）、
//!   選びに足し、`enabledPlugins` から外し（二重に読ませない）、束を作り直す
//! - claude が持っていた MCP のトークンは移せない（ccc2 は読まない）。gateway を使うアカウントでは同意し直しが要る

use super::inspect::{McpServer, read_json};
use super::source::installed_in;
use super::{Catalog, Selection, bundle, gateway};
use crate::Level;
use crate::files::write_atomic;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// 移す候補 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// `name@marketplace`
    pub key: String,
    pub name: String,
    pub marketplace: String,
    pub version: String,
    /// このアカウントの claude に入っている本体（無ければ移せない）
    pub dir: Option<PathBuf>,
    /// ccc2 の台帳に既にある
    pub in_catalog: bool,
    /// このアカウントの ccc2 の選びに既にある（`enabledPlugins` から外せば束に入る）
    pub selected: bool,
    /// 移せない理由（本体が無い・台帳のレベルがアカウントより高い）
    pub blocked: Option<String>,
    /// 同梱の MCP（種類・先。値は持たない）
    pub mcp: Vec<McpServer>,
}

impl Candidate {
    /// 同梱の MCP のうち、gateway で同意し直しが要るかもしれないもの（http・sse。stdio はトークンを持たない）。
    pub fn needs_consent(&self) -> Vec<&McpServer> {
        self.mcp
            .iter()
            .filter(|m| matches!(m.kind.as_str(), "http" | "sse"))
            .collect()
    }
}

/// 移す候補（`enabledPlugins` で有効なもの。名前の順）。
pub fn candidates(root: &Path, account_dir: &Path, level: Level) -> Vec<Candidate> {
    let cat = Catalog::load(root).unwrap_or_default();
    let sel = Selection::load(account_dir).unwrap_or_default();
    let installed = installed_in(&account_dir.join("claude"));
    let mut out: Vec<Candidate> = bundle::enabled_by_claude(account_dir)
        .into_iter()
        .map(|key| {
            let (name, mkt) = super::split_key(&key);
            let mkt = mkt.unwrap_or_default();
            let body = installed
                .iter()
                .find(|(n, m, ..)| *n == name && *m == mkt)
                .map(|(_, _, p, v, _)| (p.clone(), v.clone()));
            let entry = cat.plugins.get(&key);
            let dir = body
                .as_ref()
                .map(|(p, _)| p.clone())
                .filter(|p| p.is_dir());
            let blocked = match entry {
                Some(e) if !level.can_read(e.level) => Some(format!(
                    "台帳のレベル {} がこのアカウントのレベル {} より高いので移せません",
                    e.level.label(),
                    level.label()
                )),
                Some(_) => None,
                None if dir.is_none() => Some(
                    "このアカウントの claude に本体がありません（/plugin で入れ直すか、ccc2 の「入れる」で marketplace から入れてください）"
                        .into(),
                ),
                None => None,
            };
            let mcp = dir
                .as_deref()
                .or(entry.map(|e| e.path.as_path()))
                .and_then(|d| super::inspect(d).ok())
                .map(|c| c.mcp)
                .unwrap_or_default();
            Candidate {
                version: body
                    .map(|(_, v)| v)
                    .or(entry.map(|e| e.version.clone()))
                    .unwrap_or_default(),
                in_catalog: entry.is_some(),
                selected: sel.get(&key).is_some(),
                key,
                name,
                marketplace: mkt,
                dir,
                blocked,
                mcp,
            }
        })
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// profile の settings.json の `enabledPlugins` から外す（ほかの設定はそのまま。無ければ何もしない）。
pub fn disable_in_profile(account_dir: &Path, keys: &[String]) -> Result<(), String> {
    let p = account_dir.join("profile").join("settings.json");
    let Some(mut v) = read_json(&p) else {
        return Ok(());
    };
    let Some(m) = v.get_mut("enabledPlugins").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let before = m.len();
    for k in keys {
        m.remove(k);
    }
    if m.len() == before {
        return Ok(());
    }
    write_atomic(&p, &(serde_json::to_string_pretty(&v).unwrap() + "\n"))
        .map_err(|e| format!("{} に書けません: {e}", p.display()))
}

/// 移した後の案内（画面と結果の文。値は含めない）。
pub fn after_note(moved: &[Candidate], account_id: &str, gateway_on: bool) -> String {
    let mut s = String::new();
    let consent: Vec<String> = moved
        .iter()
        .flat_map(|c| {
            c.needs_consent()
                .into_iter()
                .map(move |m| format!("{}/{}", c.name, m.name))
        })
        .collect();
    if !consent.is_empty() {
        if gateway_on {
            s.push_str(&format!(
                "同意し直しが要ります: claude が持っていた MCP のトークンは移せません（ccc2 は読みません）。設定 → plugin の「MCP（gateway）」で「ブラウザで同意する」を押してください（{}）。\n",
                consent.join("・")
            ));
        } else {
            s.push_str(&format!(
                "MCP（{}）は今までどおり claude が直接つなぎます（gateway を使うようにすると ccc2 が中継し、そのときに同意し直します）。\n",
                consent.join("・")
            ));
        }
    }
    s.push_str(
        "Main session は起動し直すと ccc2 の束から読みます（Epic Agent は次に起動するときから）。\n",
    );
    s.push_str(&format!(
        "claude の側の重複を残さないために（任意）: 本体を消すなら端末で `CLAUDE_CONFIG_DIR=~/.ccc2/accounts/{account_id}/claude claude plugin uninstall <name@marketplace>`。\
         claude が持っていた MCP のトークンを消すなら、Main session の /mcp の画面でそのサーバーの認証を消すか `claude mcp logout <サーバーの名前>`（同じ CLAUDE_CONFIG_DIR で）。"
    ));
    s
}

/// profile/mcp.json のサーバーで、gateway に載せると道具の名前が変わるもの（`mcp__<サーバー>` → `mcp__plugin_ccc2-<ID>_<サーバー>`）。
pub fn renamed_profile_servers(account_dir: &Path) -> Vec<String> {
    gateway::profile_servers(account_dir)
        .into_iter()
        .filter(|(_, d)| gateway::is_gateway_kind(d))
        .map(|(k, _)| k)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::tests::fake_plugin;
    use crate::plugins::{CatalogEntry, Origin, Target};
    use serde_json::json;

    /// このアカウントの claude に /plugin で入れた plugin を 2 つ置く（架空）。
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let acc = root.join("accounts/work");
        let claude = acc.join("claude");
        let mut plugins = serde_json::Map::new();
        for (n, v) in [("acme-bridge", "0.6.0"), ("acme-notes", "1.0.0")] {
            let body = claude.join(format!("plugins/cache/acme-market/{n}/{v}"));
            fake_plugin(&body, n, v);
            plugins.insert(
                format!("{n}@acme-market"),
                json!([{"scope": "user", "installPath": body, "version": v}]),
            );
        }
        std::fs::create_dir_all(claude.join("plugins")).unwrap();
        std::fs::write(
            claude.join("plugins/installed_plugins.json"),
            json!({"version": 2, "plugins": plugins}).to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(acc.join("profile")).unwrap();
        std::fs::write(
            acc.join("profile/settings.json"),
            json!({"model": "opus", "enabledPlugins": {
                "acme-bridge@acme-market": true,
                "acme-notes@acme-market": true,
                "acme-gone@acme-market": true,
                "acme-off@acme-market": false}})
            .to_string(),
        )
        .unwrap();
        (t, root, acc)
    }

    #[test]
    fn enabled_plugins_are_listed_with_their_mcp_and_blockers() {
        let (_t, root, acc) = setup();
        let c = candidates(&root, &acc, Level::A);
        let keys: Vec<&str> = c.iter().map(|x| x.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "acme-bridge@acme-market",
                "acme-gone@acme-market",
                "acme-notes@acme-market"
            ],
            "有効なものだけ"
        );
        let bridge = &c[0];
        assert!(bridge.dir.is_some() && bridge.blocked.is_none());
        assert_eq!(bridge.version, "0.6.0");
        assert_eq!(
            bridge
                .needs_consent()
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>(),
            vec!["acme-bridge-wiki"],
            "http は同意し直しが要る（stdio は要らない）"
        );
        assert!(c[1].blocked.as_ref().unwrap().contains("本体がありません"));
        // 台帳でレベルの高いものは移せない
        let mut cat = Catalog::default();
        cat.plugins.insert(
            "acme-notes@acme-market".into(),
            CatalogEntry {
                name: "acme-notes".into(),
                marketplace: "acme-market".into(),
                version: "1.0.0".into(),
                path: c[2].dir.clone().unwrap(),
                git_sha: None,
                level: Level::S,
                first_account: "other".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
        cat.save(&root).unwrap();
        let mut sel = Selection::default();
        sel.upsert("acme-notes@acme-market", Target::Both);
        sel.save(&acc).unwrap();
        let c = candidates(&root, &acc, Level::A);
        assert!(c[2].in_catalog && c[2].selected);
        assert!(c[2].blocked.as_ref().unwrap().contains("レベル"));
    }

    #[test]
    fn disabling_keeps_other_settings() {
        let (_t, _root, acc) = setup();
        disable_in_profile(&acc, &["acme-bridge@acme-market".into()]).unwrap();
        let v = read_json(&acc.join("profile/settings.json")).unwrap();
        assert_eq!(v["model"], "opus");
        assert!(v["enabledPlugins"].get("acme-bridge@acme-market").is_none());
        assert_eq!(v["enabledPlugins"]["acme-notes@acme-market"], true);
        assert_eq!(v["enabledPlugins"]["acme-off@acme-market"], false);
        // 並びは serde_json の機能（preserve_order）で変わるので並べ替えて比べる
        let mut left = bundle::enabled_by_claude(&acc);
        left.sort();
        assert_eq!(
            left,
            vec!["acme-gone@acme-market", "acme-notes@acme-market"]
        );
    }

    #[test]
    fn the_note_asks_for_consent_only_with_the_gateway() {
        let (_t, root, acc) = setup();
        let c = candidates(&root, &acc, Level::A);
        let on = after_note(&c[..1], "work", true);
        assert!(on.contains("同意し直しが要ります") && on.contains("acme-bridge/acme-bridge-wiki"));
        assert!(on.contains("plugin uninstall") && on.contains("accounts/work/claude"));
        let off = after_note(&c[..1], "work", false);
        assert!(!off.contains("同意し直しが要ります") && off.contains("claude が直接つなぎます"));
    }
}
