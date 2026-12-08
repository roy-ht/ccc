//! フォームの道具の試験（docs/ccc2-forms.md）。

use crate::{Role, Server};
use ccc2_board::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn server(board: Board, role: Role) -> Server {
    Server {
        board,
        role,
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: None,
    }
}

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

/// 架空のフォーム（全部の部品を使う）。
fn sample() -> Value {
    json!({
        "title": "残りの判断",
        "sections": [
            {"title": "設計", "questions": [
                {"id": "plan", "kind": "choice", "label": "どの案にしますか",
                 "options": [{"value": "a", "label": "A 案"}, {"value": "b", "label": "B 案"}],
                 "recommended": "a", "reason": "速い"},
                {"id": "checks", "kind": "multi", "label": "どれを入れますか",
                 "options": ["X", "Y"], "recommended": ["X"]},
            ]},
            {"title": "片付け", "questions": [
                {"id": "merge", "kind": "yesno", "label": "今マージしますか", "recommended": "yes"},
                {"id": "files", "kind": "table", "label": "残ったファイル", "columns": ["消す", "残す"],
                 "rows": [{"id": "r1", "label": "work/a.log"}, {"id": "r2", "label": "work/b.db"}],
                 "recommended": {"r1": "消す", "r2": "残す"}},
                {"id": "name", "kind": "text", "label": "ブランチの名前"},
                {"id": "count", "kind": "number", "label": "並べる数", "min": 1, "max": 20, "recommended": 5},
            ]},
        ],
    })
}

#[test]
fn form_tools_are_only_for_main() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let main = server(Board::open(&path).unwrap(), Role::Main);
    let n = names(&main);
    assert!(n.contains(&"form".to_string()) && n.contains(&"form_withdraw".to_string()));
    let worker = server(Board::open(&path).unwrap(), Role::Worker { epic_id: 1 });
    let n = names(&worker);
    assert!(!n.contains(&"form".to_string()) && !n.contains(&"form_withdraw".to_string()));
    let (err, text) = call(&worker, "form", sample());
    assert!(err, "Epic Agent は使えない: {text}");
    assert!(worker.board.open_forms().unwrap().is_empty());
}

#[test]
fn form_returns_at_once_and_answer_reaches_main() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    let (err, text) = call(&main, "form", sample());
    assert!(!err, "{text}");
    assert!(
        text.contains("フォーム F1「残りの判断」を出しました（質問 6 件）"),
        "{text}"
    );
    // 答えを待たずに戻る: まだ答え待ちで、Main への知らせも無い
    let open = main.board.open_forms().unwrap();
    assert_eq!(open.len(), 1);
    assert!(main.board.pending_outbox().unwrap().is_empty());

    // 人間が答える（推しから変える・保留・選ばず意見だけ）
    let f = &open[0];
    let mut a = f.spec.recommended();
    a.sections[0]
        .picks
        .insert("checks".into(), Pick::Multi(vec!["X".into(), "Y".into()]));
    a.sections[0].comment = "Y も要る".into();
    a.sections[1].picks.insert("merge".into(), Pick::Hold);
    a.sections[1].picks.insert(
        "files".into(),
        Pick::Table(BTreeMap::from([
            ("r1".into(), "消す".into()),
            ("r2".into(), "消す".into()),
        ])),
    );
    a.sections[1].comment = "名前は任せます".into();
    main.board.answer_form(f.id, &a, "main").unwrap();

    let out = main.board.pending_outbox().unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].target, "main");
    let t = &out[0].text;
    assert!(
        t.starts_with("[ccc] フォーム F1「残りの判断」に人間が答えました。"),
        "{t}"
    );
    for want in [
        "■ 設計",
        "- plan（どの案にしますか）: a「A 案」（推しのまま）",
        "- checks（どれを入れますか）: 「X」, 「Y」（推しと違う）",
        "- 意見: Y も要る",
        "■ 片付け",
        "- merge（今マージしますか）: 保留",
        "- files（残ったファイル）: r1 work/a.log=消す, r2 work/b.db=消す（推しと違う: r2）",
        "- name（ブランチの名前）: 選ばず（意見で答えた）",
        "- count（並べる数）: 5（推しのまま）",
        "- 意見: 名前は任せます",
    ] {
        assert!(t.contains(want), "{want} が無い:\n{t}");
    }
    // Task Board のやり取りにも残る
    let m = main.board.messages_for_reference("form:1").unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].kind, MessageKind::Judgment);

    // 答えた後は変えられない・取り下げられない
    let f = main.board.get_form(1).unwrap();
    assert_eq!(f.state, FormState::Answered);
    assert_eq!(f.answer.as_ref(), Some(&a));
    assert!(
        main.board
            .answer_form(1, &f.spec.recommended(), "main")
            .is_err()
    );
    assert_eq!(main.board.get_form(1).unwrap().answer.as_ref(), Some(&a));
    let (err, _) = call(&main, "form_withdraw", json!({"form": "F1"}));
    assert!(err);
    assert!(main.board.open_forms().unwrap().is_empty());
    assert_eq!(main.board.pending_outbox().unwrap().len(), 1);
}

#[test]
fn withdrawn_form_cannot_be_answered() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    call(&main, "form", sample());
    let (err, text) = call(&main, "form_withdraw", json!({"form": "F1"}));
    assert!(!err, "{text}");
    assert!(main.board.open_forms().unwrap().is_empty());
    let f = main.board.get_form(1).unwrap();
    assert_eq!(f.state, FormState::Withdrawn);
    assert!(
        main.board
            .answer_form(1, &f.spec.recommended(), "main")
            .is_err()
    );
}

#[test]
fn form_rejects_bad_shapes() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    let bad = [
        (json!({"title": "t"}), "questions"),
        (
            json!({"title": "t", "questions": [{"kind": "choice", "label": "q", "options": ["a"]}]}),
            "recommended",
        ),
        (
            json!({"title": "t", "questions": [{"kind": "choice", "label": "q", "options": ["a"], "recommended": "z"}]}),
            "選択肢にありません",
        ),
        (
            json!({"title": "t", "questions": [{"kind": "table", "label": "q", "columns": ["消す", "残す"], "rows": ["a", "b"], "recommended": {"r1": "消す"}}]}),
            "推しがありません",
        ),
        (
            json!({"title": "t", "questions": [{"kind": "slider", "label": "q"}]}),
            "使えません",
        ),
        (
            json!({"title": "t", "questions": [{"id": "x", "kind": "text", "label": "q"}, {"id": "x", "kind": "text", "label": "r"}]}),
            "重なって",
        ),
    ];
    for (args, want) in bad {
        let (err, text) = call(&main, "form", args.clone());
        assert!(err && text.contains(want), "{args} → {text}");
    }
    assert!(main.board.open_forms().unwrap().is_empty());
    // questions だけ・文字列の選択肢・全行同じ推しは通る
    let (err, text) = call(
        &main,
        "form",
        json!({"title": "t", "questions": [
            {"kind": "yesno", "label": "q", "recommended": "no"},
            {"kind": "table", "label": "t", "columns": ["見送る", "続けさせる"], "rows": ["条件 1", "条件 2"], "recommended": "見送る"},
        ]}),
    );
    assert!(!err, "{text}");
}

#[test]
fn answer_with_wrong_shape_is_refused() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    call(&main, "form", sample());
    let f = main.board.get_form(1).unwrap();
    let mut a = f.spec.recommended();
    a.sections[0]
        .picks
        .insert("plan".into(), Pick::Choice("zzz".into()));
    assert!(main.board.answer_form(1, &a, "main").is_err());
    let mut a = f.spec.recommended();
    a.sections[1]
        .picks
        .insert("count".into(), Pick::Number(99.0));
    assert!(main.board.answer_form(1, &a, "main").is_err());
    assert_eq!(main.board.get_form(1).unwrap().state, FormState::Open);
}

#[test]
fn form_project_follows_arg_then_epic_then_the_input_tag_and_answer_carries_it() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    for name in ["web", "infra"] {
        main.board
            .create_project(&NewProject {
                name: name.into(),
                host: None,
                dir: format!("/src/{name}"),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
                instructions: String::new(),
            })
            .unwrap();
    }
    // 札の無い入力のあと: Project 無し
    main.board.note_main_input("こんにちは").unwrap();
    let (err, _) = call(&main, "form", sample());
    assert!(!err);
    assert_eq!(main.board.get_form(1).unwrap().spec.project, None);
    // 札の付いた入力のあと: その札
    main.board
        .note_main_input("[Project: infra] どう？")
        .unwrap();
    call(&main, "form", sample());
    assert_eq!(
        main.board.get_form(2).unwrap().spec.project.as_deref(),
        Some("infra")
    );
    // 引数で指定（大文字・小文字は登録の名前にそろえる）・無い Project は断る
    let mut a = sample();
    a["project"] = json!("WEB");
    call(&main, "form", a.clone());
    assert_eq!(
        main.board.get_form(3).unwrap().spec.project.as_deref(),
        Some("web")
    );
    a["project"] = json!("zzz");
    let (err, _) = call(&main, "form", a);
    assert!(err);
    // 答えの知らせに札が付く
    let f = main.board.get_form(2).unwrap();
    main.board
        .answer_form(f.id, &f.spec.recommended(), "main")
        .unwrap();
    let out = main.board.pending_outbox().unwrap();
    assert!(
        out[0]
            .text
            .starts_with("[ccc] [Project: infra] フォーム F2"),
        "{}",
        out[0].text
    );
}

#[test]
fn thread_post_checks_the_project() {
    let main = server(Board::open_in_memory().unwrap(), Role::Main);
    main.board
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
    let (err, text) = call(&main, "thread_post", json!({"project": "web", "text": "x"}));
    assert!(!err, "{text}");
    assert!(
        text.contains("Project「web」の話として書きました"),
        "{text}"
    );
    let (err, _) = call(&main, "thread_post", json!({"project": "zzz", "text": "x"}));
    assert!(err);
    let (err, _) = call(&main, "thread_post", json!({"project": "web", "text": " "}));
    assert!(err);
    // Epic Agent には出さない
    let w = server(
        Board::open_in_memory().unwrap(),
        Role::Worker { epic_id: 1 },
    );
    assert!(!names(&w).contains(&"thread_post".to_string()));
}
