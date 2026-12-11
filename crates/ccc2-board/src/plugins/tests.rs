//! plugin の導入の管理のテスト（名前はすべて架空）。

use super::source::{From, candidates, resolve, search};
use super::*;
use crate::Board;
use crate::plugins::request::{NewPluginRequest, parse_request_ref};
use serde_json::json;
use std::path::Path;

/// 架空の plugin の本体を作る（skill・command・hooks・同梱の MCP）。
pub(crate) fn fake_plugin(dir: &Path, name: &str, version: &str) {
    std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    std::fs::write(
        dir.join(".claude-plugin/plugin.json"),
        json!({"name": name, "version": version, "description": "架空の plugin"}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("skills/wiki-search")).unwrap();
    std::fs::write(
        dir.join("skills/wiki-search/SKILL.md"),
        "---\nname: wiki-search\n---\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("commands")).unwrap();
    std::fs::write(dir.join("commands/hello.md"), "hello").unwrap();
    std::fs::create_dir_all(dir.join("hooks")).unwrap();
    std::fs::write(
        dir.join("hooks/hooks.json"),
        json!({"hooks": {"PreToolUse": [{"matcher": format!("^mcp__(plugin_)?{name}[_-].*"),
            "hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/hooks/guard.sh"}]}]}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(dir.join("hooks/guard.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        dir.join(".mcp.json"),
        json!({"mcpServers": {
            format!("{name}-wiki"): {"type": "http", "url": "https://wiki.example.invalid/mcp",
                "headers": {"Authorization": "Bearer literal-value-not-shown"}},
            format!("{name}-local"): {"command": "${CLAUDE_PLUGIN_ROOT}/bin/server", "args": ["--port", "0"],
                "env": {"API_KEY": "${API_KEY}"}}
        }})
        .to_string(),
    )
    .unwrap();
}

fn entry(name: &str, mkt: &str, path: &Path, level: Level) -> CatalogEntry {
    CatalogEntry {
        name: name.into(),
        marketplace: mkt.into(),
        version: "1.0.0".into(),
        path: path.to_path_buf(),
        git_sha: None,
        level,
        first_account: "work".into(),
        origin: Origin::Store,
        added_at: 0,
        mcp: vec![],
    }
}

#[test]
fn inspect_lists_contents_and_hides_header_values() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("acme-bridge");
    fake_plugin(&d, "acme-bridge", "0.6.0");
    let c = inspect(&d).unwrap();
    assert_eq!(c.name, "acme-bridge");
    assert_eq!(c.version, "0.6.0");
    assert_eq!(c.skills, vec!["wiki-search"]);
    assert_eq!(c.commands, vec!["hello"]);
    assert!(c.hooks.contains("guard.sh"), "hooks は全文を出す");
    assert_eq!(c.mcp.len(), 2);
    let wiki = c.mcp.iter().find(|m| m.name == "acme-bridge-wiki").unwrap();
    assert_eq!(wiki.kind, "http");
    assert_eq!(wiki.headers, vec!["Authorization"]);
    let local = c
        .mcp
        .iter()
        .find(|m| m.name == "acme-bridge-local")
        .unwrap();
    assert_eq!(local.kind, "stdio");
    assert_eq!(local.target, "${CLAUDE_PLUGIN_ROOT}/bin/server --port 0");
    assert_eq!(local.env, vec!["API_KEY"]);
    let md = c.markdown();
    assert!(md.contains("hooks（任意のコマンドを動かします。全文）"));
    assert!(
        !md.contains("literal-value-not-shown"),
        "見出しの値は出さない"
    );
}

#[test]
fn inspect_reads_mcp_servers_from_the_manifest_too() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("plain");
    std::fs::create_dir_all(d.join(".claude-plugin")).unwrap();
    std::fs::write(
        d.join(".claude-plugin/plugin.json"),
        json!({"name": "plain", "mcpServers": {"x": {"type": "sse", "url": "https://x.example.invalid"}}}).to_string(),
    )
    .unwrap();
    let c = inspect(&d).unwrap();
    assert_eq!(c.mcp.len(), 1);
    assert_eq!(c.mcp[0].kind, "sse");
    // plugin.json が無くてもディレクトリの名前で読む
    let n = t.path().join("noname");
    std::fs::create_dir_all(n.join("commands")).unwrap();
    assert_eq!(inspect(&n).unwrap().name, "noname");
    assert!(inspect(&t.path().join("none")).is_err());
}

#[test]
fn catalog_and_selection_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    assert_eq!(
        Catalog::load(root).unwrap(),
        Catalog::default(),
        "無ければ空"
    );
    let mut c = Catalog::default();
    let e = entry("acme-bridge", "acme-market", &root.join("x"), Level::A);
    c.plugins.insert(e.key(), e);
    c.save(root).unwrap();
    let back = Catalog::load(root).unwrap();
    assert_eq!(back, c);
    assert!(back.find("acme-bridge").is_some());
    assert!(back.find("acme-bridge@acme-market").is_some());
    assert!(back.find("acme-bridge@other").is_none());
    // 壊れた台帳は空にしない（全部消えたように見せない）
    std::fs::write(catalog_path(root), "{").unwrap();
    assert!(Catalog::load(root).is_err());

    let acc = root.join("accounts/work");
    let mut s = Selection::load(&acc).unwrap();
    assert!(s.plugins.is_empty());
    s.upsert("acme-bridge@acme-market", Target::Main);
    s.upsert("acme-bridge@acme-market", Target::Both);
    assert_eq!(s.plugins.len(), 1);
    assert_eq!(s.plugins[0].to, Target::Both);
    assert!(s.plugins[0].mcp, "同梱の MCP は既定で入れる");
    s.save(&acc).unwrap();
    assert_eq!(Selection::load(&acc).unwrap(), s);
    assert!(s.remove("acme-bridge@acme-market"));
    assert!(!s.remove("acme-bridge@acme-market"));
}

#[test]
fn load_is_read_with_always_as_default_and_changed_by_set_load() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let acc = root.join("accounts/work");
    // load の無い今の plugins.json は always（今の動きを変えない）
    std::fs::create_dir_all(acc.join("profile")).unwrap();
    std::fs::write(
        selection_path(&acc),
        r#"{"plugins":[{"id":"acme-bridge@acme-market","to":"both"}]}"#,
    )
    .unwrap();
    assert_eq!(Selection::load(&acc).unwrap().plugins[0].load, Load::Always);
    // hooks などのある plugin は on-demand にできない
    let body = root.join("body/acme-bridge");
    fake_plugin(&body, "acme-bridge", "0.6.0");
    let mut c = Catalog::default();
    let e = entry("acme-bridge", "acme-market", &body, Level::B);
    c.plugins.insert(e.key(), e);
    c.save(root).unwrap();
    let err = set_load(&acc, "acme-bridge@acme-market", Load::OnDemand).unwrap_err();
    assert!(err.contains("hooks・MCP・command"), "{err}");
    set_load(&acc, "acme-bridge@acme-market", Load::NameOnly).unwrap();
    let raw = std::fs::read_to_string(selection_path(&acc)).unwrap();
    assert!(raw.contains(r#""load": "name-only""#), "{raw}");
    assert_eq!(
        Selection::load(&acc).unwrap().plugins[0].load,
        Load::NameOnly
    );
    assert!(set_load(&acc, "none@acme-market", Load::Always).is_err());
    for l in Load::ALL {
        assert_eq!(Load::parse(l.as_str()), Some(l));
    }
}

#[test]
fn skill_only_plugins_default_to_on_demand() {
    let t = tempfile::tempdir().unwrap();
    let full = t.path().join("acme-bridge");
    fake_plugin(&full, "acme-bridge", "0.6.0");
    assert_eq!(default_load(&full), Load::Always);
    assert_eq!(on_demand_blockers(&full), vec!["hooks", "MCP", "command"]);
    let only = t.path().join("acme-docs");
    std::fs::create_dir_all(only.join("skills/deck")).unwrap();
    std::fs::write(only.join("skills/deck/SKILL.md"), "---\nname: deck\n---\n").unwrap();
    assert_eq!(default_load(&only), Load::OnDemand);
    assert!(on_demand_blockers(&only).is_empty());
    let note = inspect(&only).unwrap().load_note();
    assert!(note.contains("既定は呼んだときだけ（on-demand）"), "{note}");
    // agents/ があれば always
    std::fs::create_dir_all(only.join("agents")).unwrap();
    std::fs::write(only.join("agents/helper.md"), "x").unwrap();
    assert_eq!(default_load(&only), Load::Always);
    assert!(
        inspect(&only)
            .unwrap()
            .load_note()
            .contains("agent があるので")
    );
    // plugin.json の hooks も数える
    let h = t.path().join("acme-hooked");
    std::fs::create_dir_all(h.join("skills/deck")).unwrap();
    std::fs::write(h.join("skills/deck/SKILL.md"), "x").unwrap();
    std::fs::create_dir_all(h.join(".claude-plugin")).unwrap();
    std::fs::write(
        h.join(".claude-plugin/plugin.json"),
        json!({"name": "acme-hooked", "hooks": {"Stop": []}}).to_string(),
    )
    .unwrap();
    assert_eq!(default_load(&h), Load::Always);
    // skill の無い空の plugin も always
    let empty = t.path().join("acme-empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert_eq!(default_load(&empty), Load::Always);
}

#[test]
fn on_demand_skills_are_indexed_with_levels_and_targets() {
    use super::bundle::tests::add_skill_only;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let acc = root.join("accounts/work");
    let body = add_skill_only(root, &acc, Load::OnDemand);
    let idx = on_demand_skills(root, &acc, Level::B).unwrap();
    let names: Vec<String> = idx.iter().map(|e| e.qualified()).collect();
    assert_eq!(names, vec!["acme-docs:deck", "acme-docs:memo"]);
    assert_eq!(idx[0].plugin_id, "acme-docs@acme-market");
    assert_eq!(idx[0].version, "1.2.0");
    assert_eq!(idx[0].dir, body.join("skills/deck"));
    assert_eq!(idx[0].description, "スライドを 作る");
    assert_eq!(idx[0].to, Target::Both);
    // always にすると出さない
    let mut s = Selection::load(&acc).unwrap();
    s.set_load("acme-docs@acme-market", Load::Always);
    s.save(&acc).unwrap();
    assert!(on_demand_skills(root, &acc, Level::B).unwrap().is_empty());
    // 束に入る plugin の skill は bundled_skills に出る（skill ボタンの一覧。Epic #272）
    let b = bundled_skills(root, &acc, Level::B, Agent::Main).unwrap();
    let names: Vec<String> = b.iter().map(|e| e.qualified()).collect();
    assert_eq!(names, vec!["acme-docs:deck", "acme-docs:memo"]);
    assert_eq!(b[0].load, Load::Always);
    assert_eq!(b[0].version, "1.2.0");
    assert_eq!(b[0].to, Target::Main);
    assert_eq!(b[0].description, "スライドを 作る");
    // アカウントより高いレベルの plugin は出さない
    s.set_load("acme-docs@acme-market", Load::OnDemand);
    s.save(&acc).unwrap();
    let mut c = Catalog::load(root).unwrap();
    c.plugins.get_mut("acme-docs@acme-market").unwrap().level = Level::A;
    c.save(root).unwrap();
    assert!(on_demand_skills(root, &acc, Level::B).unwrap().is_empty());
    assert_eq!(on_demand_skills(root, &acc, Level::A).unwrap().len(), 2);
    // on-demand の plugin は束に入らないので bundled_skills には出ない
    assert!(
        bundled_skills(root, &acc, Level::A, Agent::Worker)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn levels_keep_higher_plugins_from_lower_accounts() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("body")).unwrap();
    let mut c = Catalog::default();
    let e = entry(
        "secret-tool",
        "acme-market",
        &t.path().join("body"),
        Level::A,
    );
    c.plugins.insert(e.key(), e);
    let u = Use {
        id: "secret-tool@acme-market".into(),
        to: Target::Both,
        mcp: true,
        load: Load::Always,
        added_at: 0,
    };
    assert!(matches!(usable(&c, &u, Level::A), Usable::Yes(_)));
    assert!(matches!(usable(&c, &u, Level::S), Usable::Yes(_)));
    let low = usable(&c, &u, Level::B);
    assert_eq!(
        low,
        Usable::LevelTooHigh {
            plugin: Level::A,
            account: Level::B
        }
    );
    assert!(low.reason().unwrap().contains("レベル A"));
    assert_eq!(
        c.visible(Level::B).count(),
        0,
        "下のレベルには名前も出さない"
    );
    assert_eq!(c.visible(Level::A).count(), 1);
    let gone = Use {
        id: "none@acme-market".into(),
        ..u.clone()
    };
    assert_eq!(usable(&c, &gone, Level::S), Usable::Missing);
}

#[test]
fn candidates_come_from_catalog_account_and_marketplaces() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let acc = root.join("accounts/work");
    // アカウントの claude に人間が入れたもの
    let installed = acc.join("claude/plugins/cache/acme-market/acme-bridge/0.6.0");
    fake_plugin(&installed, "acme-bridge", "0.6.0");
    std::fs::write(
        acc.join("claude/plugins/installed_plugins.json"),
        json!({"version": 2, "plugins": {"acme-bridge@acme-market": [
            {"scope": "user", "installPath": installed, "version": "0.6.0", "gitCommitSha": "abc"}]}})
        .to_string(),
    )
    .unwrap();
    // store が知っている marketplace
    let loc = root.join("plugins/store/plugins/marketplaces/tools-market");
    fake_plugin(&loc.join("plugins/linter"), "linter", "2.0.0");
    std::fs::create_dir_all(loc.join(".claude-plugin")).unwrap();
    std::fs::write(
        loc.join(".claude-plugin/marketplace.json"),
        json!({"name": "tools-market", "plugins": [
            {"name": "linter", "source": "./plugins/linter", "description": "架空の整形の道具", "version": "2.0.0"},
            {"name": "remote-one", "source": {"source": "github", "repo": "example/remote-one"}}
        ]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        root.join("plugins/store/plugins/known_marketplaces.json"),
        json!({"tools-market": {"installLocation": loc}}).to_string(),
    )
    .unwrap();
    let mut c = Catalog::default();
    let e = entry(
        "linter",
        "tools-market",
        &loc.join("plugins/linter"),
        Level::B,
    );
    c.plugins.insert(e.key(), e);

    let cands = candidates(root, &acc, &c);
    let keys: Vec<String> = cands.iter().map(|c| c.key()).collect();
    assert_eq!(
        keys,
        vec![
            "linter@tools-market",
            "acme-bridge@acme-market",
            "remote-one@tools-market"
        ],
        "台帳にあるものは台帳のものを使う（重ねない）"
    );
    assert_eq!(cands[0].from, From::Catalog);
    assert_eq!(
        cands[1].from,
        From::Account {
            git_sha: Some("abc".into())
        }
    );
    assert!(
        cands[2].dir.is_none(),
        "git の出どころは取得するまで読めない"
    );
    assert_eq!(search(&cands, "BRIDGE").len(), 1);
    assert_eq!(search(&cands, "").len(), 3);
    assert_eq!(
        resolve(&cands, "acme-bridge").unwrap().marketplace,
        "acme-market"
    );
    assert!(resolve(&cands, "nothing").is_err());
}

#[test]
fn requests_go_from_open_to_done_and_notify_main() {
    let b = Board::open_in_memory().unwrap();
    let n = NewPluginRequest {
        op: Some(PluginOp::Install),
        plugin: "acme-bridge@acme-market".into(),
        target: "both".into(),
        reason: "wiki を読むため".into(),
        source: "account".into(),
        detail: "- 名前: acme-bridge".into(),
    };
    let r = b.add_plugin_request(&n).unwrap();
    assert_eq!(r.label(), "P1");
    assert_eq!(parse_request_ref("p1"), Some(1));
    assert!(
        b.add_plugin_request(&n).is_err(),
        "同じ plugin の依頼を重ねない"
    );
    assert_eq!(b.plugin_requests_active().unwrap().len(), 1);
    assert!(
        b.finish_plugin_request(r.id, true, "", "main").is_err(),
        "承認の前に済ませない"
    );
    b.approve_plugin_request(r.id).unwrap();
    assert!(b.approve_plugin_request(r.id).is_err());
    let done = b
        .finish_plugin_request(r.id, true, "束に入れました。", "main")
        .unwrap();
    assert_eq!(done.state, RequestState::Done);
    assert_eq!(done.restart, "asked", "済んだら起動し直しを聞く");
    assert_eq!(b.plugin_restart_questions().unwrap().len(), 1);
    let out = b.pending_outbox().unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].target, "main");
    assert!(
        out[0]
            .text
            .contains("起動し直すかは画面で人間に聞いています")
    );
    let a = b.answer_plugin_restart(r.id, false).unwrap();
    assert_eq!(a.restart, "later");
    assert!(b.plugin_restart_questions().unwrap().is_empty());
    // 済んだ後は同じ plugin の依頼をまた作れる
    let r2 = b
        .add_plugin_request(&NewPluginRequest {
            op: Some(PluginOp::Remove),
            plugin: n.plugin,
            ..Default::default()
        })
        .unwrap();
    let rej = b.reject_plugin_request(r2.id, "まだ使う", "main").unwrap();
    assert_eq!(rej.state, RequestState::Rejected);
    assert!(b.pending_outbox().unwrap()[1].text.contains("まだ使う"));
    assert!(b.withdraw_plugin_request(r2.id).is_err());
}
