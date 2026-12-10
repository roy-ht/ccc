//! plugin の道具の試験（名前はすべて架空）。

use crate::{Peers, Role, Server};
use ccc2_board::plugins::{Catalog, CatalogEntry, Origin, Selection, Target};
use ccc2_board::*;
use serde_json::{Value, json};
use std::path::Path;

fn call(s: &Server, name: &str, args: Value) -> (bool, String) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
        .unwrap();
    let res = &r["result"];
    (
        res["isError"].as_bool().unwrap_or(false),
        res["content"][0]["text"].as_str().unwrap_or("").to_string(),
    )
}

fn names(s: &Server) -> Vec<String> {
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

fn fake_plugin(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    std::fs::write(
        dir.join(".claude-plugin/plugin.json"),
        json!({"name": name, "version": "1.0.0"}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("hooks")).unwrap();
    std::fs::write(
        dir.join("hooks/hooks.json"),
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "echo started"}]}]}}).to_string(),
    )
    .unwrap();
}

/// アカウント 2 つ（work: A、home: B）と、台帳に A の plugin・B の plugin。
fn setup() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    std::fs::write(
        root.join("levels.json"),
        r#"{"accounts":{"work":"A","home":"B"}}"#,
    )
    .unwrap();
    let mut c = Catalog::default();
    for (name, level) in [("secret-tool", Level::A), ("open-tool", Level::B)] {
        let path = root.join("plugins/store/cache/acme-market").join(name);
        fake_plugin(&path, name);
        c.plugins.insert(
            format!("{name}@acme-market"),
            CatalogEntry {
                name: name.into(),
                marketplace: "acme-market".into(),
                version: "1.0.0".into(),
                path,
                git_sha: None,
                level,
                first_account: "work".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
    }
    c.save(root).unwrap();
    t
}

fn main_of(root: &Path, id: &str) -> Server {
    Server {
        board: Board::open(&root.join("accounts").join(id).join("board.db")).unwrap(),
        role: Role::Main,
        peers: Some(Peers {
            me: id.into(),
            root: root.to_path_buf(),
        }),
        root: Some(root.to_path_buf()),
        seen: Default::default(),
        chat_db: None,
    }
}

#[test]
fn plugin_tools_are_only_for_main() {
    let t = setup();
    let main = main_of(t.path(), "work");
    let n = names(&main);
    for x in [
        "plugin_list",
        "plugin_search",
        "plugin_install_request",
        "plugin_remove_request",
        "plugin_update_request",
        "plugin_request_withdraw",
    ] {
        assert!(n.contains(&x.to_string()), "{x}");
    }
    let worker = Server {
        board: Board::open(&t.path().join("accounts/work/board.db")).unwrap(),
        role: Role::Worker { epic_id: 1 },
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: None,
    };
    assert!(!names(&worker).iter().any(|n| n.starts_with("plugin_")));
}

#[test]
fn lower_accounts_do_not_see_higher_plugins() {
    let t = setup();
    let home = main_of(t.path(), "home");
    let (_, found) = call(&home, "plugin_search", json!({}));
    assert!(found.contains("open-tool@acme-market"), "{found}");
    assert!(
        !found.contains("secret-tool"),
        "上のレベルの名前を出さない: {found}"
    );
    let (err, text) = call(
        &home,
        "plugin_install_request",
        json!({"plugin": "secret-tool", "reason": "試す"}),
    );
    assert!(err && text.contains("見つかりません"), "{text}");
    // 選びに書かれていても、一覧に名前を出さない
    let mut s = Selection::default();
    s.upsert("secret-tool@acme-market", Target::Both);
    s.save(&t.path().join("accounts/home")).unwrap();
    let (_, list) = call(&home, "plugin_list", json!({}));
    assert!(!list.contains("secret-tool"), "{list}");

    let work = main_of(t.path(), "work");
    let (_, found) = call(&work, "plugin_search", json!({"query": "tool"}));
    assert!(
        found.contains("secret-tool") && found.contains("open-tool"),
        "{found}"
    );
}

#[test]
fn install_request_waits_for_the_human_and_shows_hooks() {
    let t = setup();
    let work = main_of(t.path(), "work");
    let (err, text) = call(
        &work,
        "plugin_install_request",
        json!({"plugin": "open-tool", "to": "main", "reason": "作業の記録を残すため"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("P1") && text.contains("承認"), "{text}");
    let r = work.board.get_plugin_request(1).unwrap();
    assert_eq!(r.plugin, "open-tool@acme-market");
    assert_eq!(r.target, "main");
    assert_eq!(r.source, "catalog");
    assert!(
        r.detail.contains("echo started"),
        "hooks の全文を確認に出す: {}",
        r.detail
    );
    assert!(r.detail.contains("起動し直し"));
    // 入れるのは承認の後（選びは変わらない）
    assert!(
        Selection::load(&t.path().join("accounts/work"))
            .unwrap()
            .plugins
            .is_empty()
    );
    let (err, text) = call(
        &work,
        "plugin_install_request",
        json!({"plugin": "open-tool", "reason": "もう一度"}),
    );
    assert!(err && text.contains("P1"), "{text}");
    let (err, text) = call(
        &work,
        "plugin_install_request",
        json!({"plugin": "open-tool"}),
    );
    assert!(err && text.contains("reason"), "{text}");
    let (_, list) = call(&work, "plugin_list", json!({}));
    assert!(list.contains("P1 open-tool@acme-market"), "{list}");
    let (err, text) = call(&work, "plugin_request_withdraw", json!({"request": "P1"}));
    assert!(!err && text.contains("取り下げ"), "{text}");
}

#[test]
fn remove_request_needs_a_plugin_in_use() {
    let t = setup();
    let work = main_of(t.path(), "work");
    let (err, text) = call(
        &work,
        "plugin_remove_request",
        json!({"plugin": "open-tool"}),
    );
    assert!(err && text.contains("使っていません"), "{text}");
    let mut s = Selection::default();
    s.upsert("open-tool@acme-market", Target::Worker);
    s.save(&t.path().join("accounts/work")).unwrap();
    let (_, list) = call(&work, "plugin_list", json!({}));
    assert!(
        list.contains("open-tool@acme-market（バージョン 1.0.0・レベル B）出す先: Epic Agent"),
        "{list}"
    );
    let (err, text) = call(
        &work,
        "plugin_remove_request",
        json!({"plugin": "open-tool", "reason": "使わなくなった"}),
    );
    assert!(!err && text.contains("外す"), "{text}");
    let r = work.board.get_plugin_request(1).unwrap();
    assert_eq!(r.op, ccc2_board::plugins::PluginOp::Remove);
}

/// 更新: store の marketplace（手元のディレクトリ）に新しいバージョンがあれば確認を作り、差分を出す。無ければ理由だけを返す。
#[test]
fn update_request_finds_a_newer_local_version_or_says_why_not() {
    let t = setup();
    let root = t.path();
    let work = main_of(root, "work");
    let home = main_of(root, "home");
    // 新しいものがまだ無い
    let (err, text) = call(
        &work,
        "plugin_update_request",
        json!({"plugin": "open-tool", "reason": "新しい機能を使う"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("確認は出していません") && text.contains("1.0.0"),
        "{text}"
    );
    assert!(work.board.plugin_requests_active().unwrap().is_empty());
    // 手元の marketplace（source が directory）に 1.2.0 を置く
    let mkt = root.join("src-market");
    let body = mkt.join("plugins/open-tool");
    fake_plugin(&body, "open-tool");
    std::fs::write(
        body.join(".claude-plugin/plugin.json"),
        json!({"name": "open-tool", "version": "1.2.0"}).to_string(),
    )
    .unwrap();
    std::fs::write(
        body.join("hooks/hooks.json"),
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "echo started v2"}]}]}}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
    std::fs::write(
        mkt.join(".claude-plugin/marketplace.json"),
        json!({"name": "acme-market", "plugins": [{"name": "open-tool", "version": "1.2.0", "source": "./plugins/open-tool"}]}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("plugins/store/plugins")).unwrap();
    std::fs::write(
        root.join("plugins/store/plugins/known_marketplaces.json"),
        json!({"acme-market": {"source": {"source": "directory", "path": mkt}, "installLocation": mkt}}).to_string(),
    )
    .unwrap();
    // 理由は要る
    let (err, _) = call(
        &work,
        "plugin_update_request",
        json!({"plugin": "open-tool"}),
    );
    assert!(err);
    let (err, text) = call(
        &work,
        "plugin_update_request",
        json!({"plugin": "open-tool", "reason": "新しい機能を使う"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("P1") && text.contains("1.0.0 → 1.2.0"),
        "{text}"
    );
    let r = work.board.get_plugin_request(1).unwrap();
    assert_eq!(r.op, ccc2_board::plugins::PluginOp::Update);
    assert_eq!(r.plugin, "open-tool@acme-market");
    let plan = r.update_plan().unwrap();
    assert_eq!(plan.found.version, "1.2.0");
    let lines: Vec<&str> = r.detail.lines().collect();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("- ") && l.contains("\"echo started\"")),
        "{}",
        r.detail
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("+ ") && l.contains("echo started v2")),
        "{}",
        r.detail
    );
    assert!(
        r.detail.contains("~ 変わった: hooks/hooks.json"),
        "{}",
        r.detail
    );
    // 同じ plugin に確認待ちがあれば断る
    let (err, text) = call(
        &work,
        "plugin_update_request",
        json!({"plugin": "open-tool", "reason": "もう一度"}),
    );
    assert!(err && text.contains("P1"), "{text}");
    // 下のアカウントには上のレベルの plugin が無いものとして扱う
    let (err, text) = call(
        &home,
        "plugin_update_request",
        json!({"plugin": "secret-tool", "reason": "試す"}),
    );
    assert!(!err && text.contains("登録一覧にありません"), "{text}");
    // 入れ直す（追加の）確認には、登録一覧より新しいものが手元にあることを出す
    let (err, text) = call(
        &home,
        "plugin_install_request",
        json!({"plugin": "open-tool", "reason": "使う"}),
    );
    assert!(!err, "{text}");
    let r = home.board.get_plugin_request(1).unwrap();
    assert!(r.detail.contains("新しいバージョン 1.2.0"), "{}", r.detail);
}

#[test]
fn skill_refs_in_epic_text_become_reading_instructions() {
    use ccc2_board::plugins::Load;
    let t = setup();
    let root = t.path();
    // skill だけの plugin（B）を home で「呼んだときだけ」にする
    let body = root.join("plugins/imported/acme-market/acme-docs/1.2.0");
    std::fs::create_dir_all(body.join("skills/deck")).unwrap();
    std::fs::write(
        body.join("skills/deck/SKILL.md"),
        "---\nname: deck\ndescription: スライドを作る\n---\n",
    )
    .unwrap();
    let mut c = Catalog::load(root).unwrap();
    c.plugins.insert(
        "acme-docs@acme-market".into(),
        CatalogEntry {
            name: "acme-docs".into(),
            marketplace: "acme-market".into(),
            version: "1.2.0".into(),
            path: body.clone(),
            git_sha: None,
            level: Level::B,
            first_account: "home".into(),
            origin: Origin::Store,
            added_at: 0,
            mcp: vec![],
        },
    );
    c.save(root).unwrap();
    let acc = root.join("accounts/home");
    let mut s = Selection::default();
    s.upsert("acme-docs@acme-market", Target::Both);
    s.set_load("acme-docs@acme-market", Load::OnDemand);
    s.save(&acc).unwrap();
    let srv = main_of(root, "home");
    srv.board
        .create_project(&NewProject {
            name: "web".into(),
            host: None,
            dir: "/src/web".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
        })
        .unwrap();
    let (err, text) = call(
        &srv,
        "epic_create",
        json!({"project":"web","title":"x","goal":"資料を作る。/skill:deck を使う /skill:nope","criteria":["c"]}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains(
            "skill nope は見つかりません（呼んだときだけの skill の一覧: acme-docs:deck）"
        ),
        "{text}"
    );
    let epic = &srv.board.list_epics().unwrap()[0];
    let want = format!(
        "資料を作る。[skill deck（acme-docs@acme-market 1.2.0）] 手順は {}/SKILL.md 。まずこれを読んで従う。scripts/ などの相対パスは、この SKILL.md のあるディレクトリが基点。 を使う /skill:nope",
        body.join("skills/deck").display()
    );
    assert_eq!(epic.goal, want);
    // epic_instruct の文も置き換える（見つかれば何も添えない）
    let (err, text) = call(
        &srv,
        "epic_instruct",
        json!({"epic_id": epic.id, "text": "/skill:acme-docs:deck で直す"}),
    );
    assert!(!err && !text.contains("見つかりません"), "{text}");
    let msgs = srv.board.messages_for_epic(epic.id).unwrap();
    assert!(
        msgs.iter().any(|m| m
            .body
            .starts_with("[skill deck（acme-docs@acme-market 1.2.0）]")),
        "{msgs:?}"
    );
    // 出す先が Main だけなら Epic Agent へは置き換えない
    let mut s = Selection::load(&acc).unwrap();
    s.upsert("acme-docs@acme-market", Target::Main);
    s.save(&acc).unwrap();
    let (_, text) = call(
        &srv,
        "epic_instruct",
        json!({"epic_id": epic.id, "text": "/skill:deck"}),
    );
    assert!(
        text.contains("skill deck は見つかりません（呼んだときだけの skill の一覧: なし）"),
        "{text}"
    );
}
