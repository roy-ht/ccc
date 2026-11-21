use super::*;
use crate::Peers;
use ccc2_board::{Board, EpicState, MessageKind, NewEpic, NewProject, TaskState};

/// 連携の無いサーバー。
fn server(board: Board, role: Role) -> Server {
    Server {
        board,
        role,
        peers: None,
        root: None,
        seen: Default::default(),
    }
}

fn call(s: &Server, name: &str, args: Value) -> (bool, String) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
        .unwrap();
    let res = &r["result"];
    let out = (
        res["isError"].as_bool().unwrap_or(false),
        res["content"][0]["text"].as_str().unwrap_or("").to_string(),
    );
    golden::check(&s.board, &s.role, name, &args, &out);
    out
}

#[test]
fn initialize_and_list_tools() {
    let s = server(Board::open_in_memory().unwrap(), Role::Main);
    let r = s.handle(&json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26"}})).unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert!(
        s.handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .is_none()
    );
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    let names: Vec<_> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"epic_create".to_string()));
    assert!(!names.contains(&"report_done".to_string()));
}

#[test]
fn main_creates_worker_reports_main_is_notified() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let main = server(Board::open(&path).unwrap(), Role::Main);
    main.board
        .create_project(&NewProject {
            name: "tmp".into(),
            host: None,
            dir: "/tmp".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
        })
        .unwrap();
    let (err, text) = call(
        &main,
        "epic_create",
        json!({"project":"tmp","title":"調査","goal":"g","criteria":["c"]}),
    );
    assert!(!err, "{text}");
    let id = main.board.list_epics().unwrap()[0].id;
    let worker = server(Board::open(&path).unwrap(), Role::Worker { epic_id: id });
    let (err, _) = call(
        &worker,
        "epic_create",
        json!({"title":"x","goal":"g","cwd":"/tmp"}),
    );
    assert!(err, "worker can't create epics");
    let (err, text) = call(&worker, "report_done", json!({"summary":"できた"}));
    assert!(err, "完了条件の結果が要る: {text}");
    let (err, text) = call(
        &worker,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"確かめた"}]}),
    );
    assert!(!err, "{text}");
    let t = main.board.get_epic(id).unwrap();
    // 報告するだけ（閉じるのは Main session）
    assert_eq!(t.state, EpicState::Reported);
    let pending = main.board.pending_main_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, MessageKind::Report);
}

#[test]
fn ask_and_answer_round_trip() {
    let board = Board::open_in_memory().unwrap();
    let t = board
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("t", "g")
        })
        .unwrap();
    board.set_epic_state(t.id, EpicState::Running).unwrap();
    let w = server(board, Role::Worker { epic_id: t.id });
    let (_, text) = call(&w, "ask", json!({"question":"A と B どちら?"}));
    assert!(text.contains("相談 #"));
    assert_eq!(
        w.board.get_epic(t.id).unwrap().state,
        EpicState::NeedsDecision
    );
    let q = w.board.pending_main_notifications().unwrap()[0].id;
    let m = server(w.board, Role::Main);
    let (err, _) = call(&m, "answer", json!({"message_id": q, "text": "A"}));
    assert!(!err);
    assert_eq!(m.board.get_epic(t.id).unwrap().state, EpicState::Running);
    let out = m.board.pending_outbox().unwrap();
    assert_eq!(out[0].target, format!("epic-{}", t.id));
    assert!(out[0].text.contains("A"));
}

fn with_projects() -> Server {
    with_projects_instructed("")
}

/// web に追加の指示を書いた Project の組。
fn with_projects_instructed(web_instructions: &str) -> Server {
    let board = Board::open_in_memory().unwrap();
    board
        .create_project(&NewProject {
            name: "web".into(),
            host: None,
            dir: "/src/web".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: web_instructions.into(),
        })
        .unwrap();
    board
        .create_project(&NewProject {
            name: "infra".into(),
            host: Some("dev".into()),
            dir: "~/infra".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
        })
        .unwrap();
    server(board, Role::Main)
}

#[test]
fn epic_create_needs_a_project_and_stays_inside_it() {
    let s = with_projects();
    // Project の指定は必須・存在しないものは一覧つきで断る
    let (err, _) = call(&s, "epic_create", json!({"title":"x","goal":"g"}));
    assert!(err);
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"nope","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(err && text.contains("web"), "{text}");
    // 外のディレクトリと .. は不可
    for cwd in ["/etc", "/src/webx", "../x"] {
        let (err, text) = call(
            &s,
            "epic_create",
            json!({"project":"web","title":"x","goal":"g","criteria":["c"],"cwd":cwd}),
        );
        assert!(err, "{cwd}: {text}");
    }
    // 相対パスは Project のディレクトリから
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"WEB","title":"x","goal":"g","criteria":["c"],"cwd":"pkg/a"}),
    );
    assert!(!err, "{text}");
    let t = &s.board.list_epics().unwrap()[0];
    assert_eq!(t.cwd, "/src/web/pkg/a");
    assert_eq!(t.machine, None);
    // 作ったら、その Project が Main session の対象になる
    assert_eq!(s.board.main_focus().unwrap().unwrap().0.name, "web");

    // リモートの Project では接続先が入り、待機のままになると伝える
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"infra","title":"y","goal":"g","criteria":["c"]}),
    );
    assert!(!err && text.contains("待機"), "{text}");
    let t = &s.board.list_epics().unwrap()[0];
    assert_eq!(t.machine.as_deref(), Some("dev"));
    assert_eq!(t.cwd, "~/infra");
}

#[test]
fn focus_and_list_projects() {
    let s = with_projects_instructed(
        "- CLAUDE_CONDUCT.md を置いて管理する\n- 変更のあとに just fmt を実行する",
    );
    let (err, text) = call(&s, "project_focus", json!({"project":"infra"}));
    assert!(!err, "{text}");
    let (_, text) = call(&s, "project_list", json!({}));
    assert!(text.contains("infra（今の対象）"), "{text}");
    let (err, _) = call(&s, "project_focus", json!({"project":"zzz"}));
    assert!(err);
    // 追加の指示: 一覧には先頭の行、対象にしたときは全文。無い Project には何も出ない
    assert!(text.contains("追加の指示（") && text.contains("CLAUDE_CONDUCT.md を置いて管理する"));
    assert!(!text.contains("just fmt"), "{text}");
    let (_, text) = call(&s, "project_focus", json!({"project":"web"}));
    assert!(
        text.contains("## この Project の追加の指示") && text.contains("just fmt"),
        "{text}"
    );
    let (_, text) = call(&s, "project_focus", json!({"project":"infra"}));
    assert!(!text.contains("追加の指示"), "{text}");
    // 同じ会話の 2 回目は、変わっていなければ全文を返さない。変わったらもう一度全文
    let (_, text) = call(&s, "project_focus", json!({"project":"web"}));
    assert!(
        !text.contains("just fmt") && text.contains("変わっていません"),
        "{text}"
    );
    let web = s.board.find_project("web").unwrap();
    let set = |text: &str| {
        s.board
            .update_project(
                web.id,
                &NewProject {
                    name: "web".into(),
                    host: None,
                    dir: "/src/web".into(),
                    shared: vec![],
                    copied: vec![],
                    cleanup: vec![],
                    instructions: text.into(),
                },
            )
            .unwrap();
    };
    set("- 変更のあとに just lint も実行する");
    let (_, text) = call(&s, "project_focus", json!({"project":"web"}));
    assert!(text.contains("just lint"), "{text}");
    set("- CLAUDE_CONDUCT.md を置いて管理する\n- 変更のあとに just fmt を実行する");
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(!err && text.contains("追加の指示"), "{text}");
}

#[test]
fn relative_cwd_is_rejected() {
    let s = server(Board::open_in_memory().unwrap(), Role::Main);
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"x","title":"x","goal":"g","criteria":["c"],"cwd":"rel"}),
    );
    assert!(err, "{text}");
}

/// 一時的な ~/.ccc2 に、レベルの違うアカウントを 3 つ用意する（b1, b2: B / a1: A）。
fn peer_root() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("config.json"),
        r#"{"accounts":[{"id":"b1","name":"個人"},{"id":"b2"},{"id":"a1","name":"会社","level":"A"}]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("levels.json"),
        r#"{"accounts":{"b1":"B","b2":"B","a1":"A"}}"#,
    )
    .unwrap();
    for id in ["b1", "b2", "a1"] {
        let b = Board::open(&root.join("accounts").join(id).join("board.db")).unwrap();
        b.create_project(&NewProject {
            name: "p".into(),
            host: None,
            dir: "/tmp".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
        })
        .unwrap();
    }
    dir
}

fn main_of(root: &std::path::Path, id: &str) -> Server {
    Server {
        board: Board::open(&root.join("accounts").join(id).join("board.db")).unwrap(),
        role: Role::Main,
        peers: Some(Peers {
            me: id.into(),
            root: root.to_path_buf(),
        }),
        root: Some(root.to_path_buf()),
        seen: Default::default(),
    }
}

#[test]
fn handoff_up_returns_only_state() {
    let dir = peer_root();
    let root = dir.path();
    let b = main_of(root, "b1");
    let a = main_of(root, "a1");
    let (err, text) = call(
        &b,
        "epic_create",
        json!({"project":"p","title":"元","goal":"g","criteria":["c"]}),
    );
    assert!(!err, "{text}");
    let btask = b.board.list_epics().unwrap()[0].id;

    // B は A を読めない・A へは引き継げる
    let (err, _) = call(&b, "peer_overview", json!({"account":"a1"}));
    assert!(err);
    let (_, text) = call(&b, "accounts_list", json!({}));
    assert!(text.contains("上のレベル: 引き継げる"), "{text}");
    let (err, text) = call(
        &b,
        "link_handoff",
        json!({"account":"a1","epic_id":btask,"title":"秘密の作業","goal":"これをして"}),
    );
    assert!(!err, "{text}");

    // A は依頼を読み、受ける
    let (_, text) = call(&a, "link_list", json!({}));
    assert!(
        text.contains("これをして") && text.contains("受付待ち"),
        "{text}"
    );
    let (err, _) = call(&a, "link_accept", json!({"link_id":1,"project":"p"}));
    assert!(err, "完了条件が要る");
    let (err, text) = call(
        &a,
        "link_accept",
        json!({"link_id":1,"project":"p","criteria":["c"]}),
    );
    assert!(!err, "{text}");
    let at = a.board.list_epics().unwrap()[0].clone();
    assert!(at.goal.contains("これをして") && at.goal.contains("link #1"));
    // 出どころ（元のアカウント・Epic・link）を持つ
    let o = at.origin.clone().unwrap();
    assert_eq!(
        (o.account.as_str(), o.epic_id, o.link_id),
        ("b1", Some(btask), 1)
    );
    // A の Epic の成果は B には見えない
    a.board
        .set_epic_result(at.id, "A の機密の成果", None)
        .unwrap();
    let (_, text) = call(&b, "link_list", json!({}));
    assert!(
        text.contains("秘密の作業") && !text.contains("機密の成果"),
        "{text}"
    );
    // 2 回は受けられない・受けた後は取り下げられない
    let (err, _) = call(
        &a,
        "link_accept",
        json!({"link_id":1,"project":"p","criteria":["c"]}),
    );
    assert!(err);
    let (err, _) = call(&b, "link_withdraw", json!({"link_id":1}));
    assert!(err);
    // A から B へは引き継げない
    let (err, _) = call(
        &a,
        "link_handoff",
        json!({"account":"b1","title":"x","goal":"y"}),
    );
    assert!(err);
}

#[test]
fn take_from_lower_and_same_level() {
    let dir = peer_root();
    let root = dir.path();
    let b = main_of(root, "b1");
    let b2 = main_of(root, "b2");
    let a = main_of(root, "a1");
    call(
        &b,
        "epic_create",
        json!({"project":"p","title":"B の仕事","goal":"B の本文","criteria":["c"]}),
    );
    let btask = b.board.list_epics().unwrap()[0].id;

    // A は B を読める
    let (err, text) = call(&a, "peer_epic", json!({"account":"b1","epic_id":btask}));
    assert!(!err && text.contains("B の本文"), "{text}");
    // A が請け負う。A の書いた目的は B に見えない
    let (err, text) = call(
        &a,
        "link_take",
        json!({"account":"b1","epic_id":btask,"project":"p","title":"A 側","goal":"A だけの指示","criteria":["c"]}),
    );
    assert!(!err, "{text}");
    let o = a.board.list_epics().unwrap()[0].origin.clone().unwrap();
    assert_eq!((o.account.as_str(), o.epic_id), ("b1", Some(btask)));
    let (_, text) = call(&b, "link_list", json!({}));
    assert!(
        text.contains("請け負い") && !text.contains("A だけの指示"),
        "{text}"
    );
    // B は A の Epic を請け負えない（読めないため）
    let (err, _) = call(
        &b,
        "link_take",
        json!({"account":"a1","epic_id":1,"project":"p","title":"x","goal":"y","criteria":["c"]}),
    );
    assert!(err);
    // 同じレベル同士は読める・請け負える
    let (err, _) = call(&b2, "peer_overview", json!({"account":"b1"}));
    assert!(!err);
    let (err, text) = call(
        &b2,
        "link_take",
        json!({"account":"b1","epic_id":btask,"project":"p","title":"b2 側","goal":"g","criteria":["c"]}),
    );
    assert!(!err, "{text}");
}

#[test]
fn project_cleanup_list_add_remove() {
    let s = with_projects();
    // 既定は空
    let (err, text) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"list"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("（なし"), "{text}");
    let (err, text) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"add","pattern":"target/"}),
    );
    assert!(
        !err && text.contains("足しました") && text.contains("target/"),
        "{text}"
    );
    let (err, text) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"add","pattern":"*.log"}),
    );
    assert!(!err, "{text}");
    let p = s.board.find_project("web").unwrap();
    assert_eq!(p.cleanup, vec!["target/", "*.log"]);
    // project_list にも出る
    let (_, text) = call(&s, "project_list", json!({}));
    assert!(
        text.contains("片付けで消してよいもの") && text.contains("target/, *.log"),
        "{text}"
    );
    // すべてに当たるもの・pattern の無い add は断る
    let (err, _) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"add","pattern":"*"}),
    );
    assert!(err);
    let (err, _) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"add"}),
    );
    assert!(err);
    let (err, text) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"remove","pattern":"target/"}),
    );
    assert!(!err && text.contains("消しました"), "{text}");
    // 無いものは消せない
    let (err, _) = call(
        &s,
        "project_cleanup",
        json!({"project":"web","action":"remove","pattern":"target/"}),
    );
    assert!(err);
    assert_eq!(s.board.find_project("web").unwrap().cleanup, vec!["*.log"]);
    // 知らない Project・Epic Agent からは使えない
    let (err, _) = call(
        &s,
        "project_cleanup",
        json!({"project":"nope","action":"list"}),
    );
    assert!(err);
    let names: Vec<String> = crate::tools::list(&Role::Worker { epic_id: 1 })
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names.contains(&"project_cleanup".to_string()));
    // 「承諾されたら足す・承諾なしに足さない」流れは役割の説明（ccc2 の launch.rs のテスト）にある
}

#[test]
fn change_resolve_and_worktree_cleanup() {
    let s = with_projects();
    let (_, _text) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    let t = s.board.list_epics().unwrap()[0].clone();
    // まだ終わっていない・worktree が無い Epic は片付けられない
    let (err, _) = call(&s, "worktree_cleanup", json!({"epic_id": t.id}));
    assert!(err);
    s.board
        .set_epic_workdir(t.id, "/w/t", Some("ccc/b/epic-1"), Some("abc"))
        .unwrap();
    s.board.set_epic_state(t.id, EpicState::Done).unwrap();
    let (err, text) = call(&s, "worktree_cleanup", json!({"epic_id": t.id}));
    assert!(!err, "{text}");
    assert!(s.board.get_epic(t.id).unwrap().cleanup_requested);

    // 衝突した Change だけを解消できる。解消の Epic は同じ Project に、base=resolve:<番号> で作る
    let c = s
        .board
        .add_change(&ccc2_board::NewChange {
            epic_id: Some(t.id),
            repo: "/src/web".into(),
            branch: "ccc/b/epic-1".into(),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: "cid".into(),
            title: "x".into(),
            base_branch: "main".into(),
        })
        .unwrap();
    let (err, _) = call(&s, "change_resolve", json!({"change_id": c.id}));
    assert!(err, "衝突していない");
    s.board.set_change_conflict(c.id, Some("a.txt")).unwrap();
    let (err, text) = call(
        &s,
        "change_resolve",
        json!({"change_id": c.id, "note": "新しい方を優先"}),
    );
    assert!(!err, "{text}");
    let r = s.board.list_epics().unwrap()[0].clone();
    assert_eq!(
        r.base.as_deref(),
        Some(format!("resolve:{}", c.id).as_str())
    );
    assert_eq!(r.project_id, t.project_id);
    assert!(r.goal.contains("a.txt") && r.goal.contains("新しい方を優先"));
    assert_eq!(s.board.list_criteria(r.id).unwrap().len(), 2);
    // 進めている間は二重に作らない
    let (err, text) = call(&s, "change_resolve", json!({"change_id": c.id}));
    assert!(err && text.contains(&format!("#{}", r.id)), "{text}");
}

/// Main session は理由を付けて Change を取り下げられ、Epic のやり取りに記録が残る
#[test]
fn main_drops_a_change_with_a_reason() {
    let s = with_projects();
    call(
        &s,
        "epic_create",
        json!({"project":"web","title":"会話欄","goal":"g","criteria":["c"]}),
    );
    let t = s.board.list_epics().unwrap()[0].clone();
    let c = s
        .board
        .add_change(&ccc2_board::NewChange {
            epic_id: Some(t.id),
            repo: "/src/web".into(),
            branch: "ccc/b/epic-1".into(),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: "cid".into(),
            title: "会話欄".into(),
            base_branch: "main".into(),
        })
        .unwrap();
    s.board.set_change_conflict(c.id, Some("a.txt")).unwrap();
    // 理由は必須
    let (err, _) = call(&s, "change_drop", json!({"change_id": c.id}));
    assert!(err);
    let (err, _) = call(&s, "change_drop", json!({"change_id": c.id, "reason": " "}));
    assert!(err);
    let (err, text) = call(
        &s,
        "change_drop",
        json!({"change_id": c.id, "reason": "Change #5 で同じ内容が取り込み済み"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("ccc/b/epic-1"), "ブランチは残す: {text}");
    let c = s.board.get_change(c.id).unwrap();
    assert_eq!(c.state, ccc2_board::ChangeState::Dropped);
    let m = s.board.messages_for_epic(t.id).unwrap().pop().unwrap();
    assert!(
        m.body.contains("Change #5 で同じ内容が取り込み済み"),
        "{}",
        m.body
    );
    assert_eq!(m.author, "main");
    assert_eq!(
        s.board.take_stack_rebuilds().unwrap(),
        vec!["/src/web".to_string()]
    );
    // 状態は stack_status にも出る（既定の形では件数だけ、state=all で行が出る）・二度は取り下げられない
    let (_, st) = call(&s, "stack_status", json!({}));
    assert!(
        !st.contains("[取り下げ]") && st.contains("Change（取り下げ 1 件）"),
        "{st}"
    );
    let (_, st) = call(&s, "stack_status", json!({"state": "all"}));
    assert!(st.contains("[取り下げ]"), "{st}");
    let (err, _) = call(
        &s,
        "change_drop",
        json!({"change_id": c.id, "reason": "again"}),
    );
    assert!(err);
}

#[test]
fn epic_agent_manages_tasks_and_main_closes_the_epic() {
    let s = with_projects();
    call(
        &s,
        "epic_create",
        json!({"project":"web","title":"目標","goal":"g","criteria":["c"]}),
    );
    let id = s.board.list_epics().unwrap()[0].id;
    let w = server(
        Board::open_in_memory().unwrap(),
        Role::Worker { epic_id: id },
    );
    // 同じ DB を使うため、Main のサーバーの board を Epic Agent の役で使い直す
    let w = Server {
        board: s.board,
        ..w
    };

    let (err, text) = call(&w, "task_add", json!({"title":"調べる"}));
    assert!(err && text.contains("goal"), "完了条件が要る: {text}");
    let (err, text) = call(
        &w,
        "task_add",
        json!({"title":"調べる","goal":"原因が分かる"}),
    );
    assert!(!err && text.contains(&format!("#{id}.1")), "{text}");
    call(
        &w,
        "task_add",
        json!({"title":"直す","detail":"a.rs","goal":"テストが通る"}),
    );
    // 終わっていない Task があると完了を報告できない
    let (err, text) = call(&w, "report_done", json!({"summary":"x"}));
    assert!(err && text.contains(&format!("#{id}.1")), "{text}");
    let (err, text) = call(
        &w,
        "task_update",
        json!({"task":"1","state":"done","handoff":"v2 を使う"}),
    );
    assert!(err && text.contains("result"), "結果が要る: {text}");
    let (err, _) = call(
        &w,
        "task_update",
        json!({"task":"1","state":"done","handoff":"v2 を使う","result":"原因は v1 の不具合"}),
    );
    assert!(!err);
    let (err, text) = call(
        &w,
        "task_update",
        json!({"task": format!("{id}.2"), "state":"dropped"}),
    );
    assert!(
        !err && text.contains("report_done"),
        "最後の Task で報告を促す: {text}"
    );
    let (err, _) = call(&w, "task_update", json!({"task":"9.9","state":"done"}));
    assert!(err, "ほかの Epic の Task は触れない");
    let (err, _) = call(&w, "task_update", json!({"task":"1","state":"half"}));
    assert!(err);
    let (err, _) = call(&w, "epic_handoff", json!({}));
    assert!(err, "何も書いていない");
    call(
        &w,
        "epic_handoff",
        json!({"done":"調べた","open":"残りは無し"}),
    );
    call(&w, "epic_handoff", json!({"next":"報告"}));
    let h = w.board.get_epic(id).unwrap().handoff;
    assert_eq!(
        (h.done.as_str(), h.next.as_str(), h.open.as_str()),
        ("調べた", "報告", "残りは無し"),
        "書かない欄は前のまま"
    );
    call(&w, "change_checkpoint", json!({"title":"前半"}));
    assert_eq!(
        w.board.get_epic(id).unwrap().checkpoint_request.as_deref(),
        Some("前半")
    );
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"ok"}],
               "artifacts":[{"kind":"data","location":"/data/out.csv","task":"1"}]}),
    );
    assert!(!err, "{text}");
    let arts = w.board.list_artifacts(id).unwrap();
    assert_eq!(
        (arts[0].location.as_str(), arts[0].task_seq),
        ("/data/out.csv", Some(1))
    );
    let (_, detail) = call(&w, "my_epic", json!({}));
    assert!(
        detail.contains("v2 を使う")
            && detail.contains("未解決: 残りは無し")
            && detail.contains("/data/out.csv")
            && detail.contains("[満たした] c — ok"),
        "{detail}"
    );

    // Main: 確認待ちの Epic に指示すると作業に戻る。Task を指した指示は Epic Agent に Task 付きで届く
    let m = Server {
        board: w.board,
        role: Role::Main,
        peers: None,
        root: None,
        seen: Default::default(),
    };
    let (err, _) = call(
        &m,
        "epic_instruct",
        json!({"epic_id": id, "text":"もう少し", "task": format!("#{id}.1")}),
    );
    assert!(!err);
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Running);
    let out = m.board.pending_outbox().unwrap();
    assert!(
        out.iter()
            .any(|o| o.text.contains(&format!("Task #{id}.1「調べる」について")))
    );
    let (err, text) = call(&m, "task_add", json!({"epic_id": id, "title":"追加"}));
    assert!(!err && text.contains(&format!("#{id}.3")), "{text}");
    // Main が閉じる。終わっていない Task（#3）があると、取り下げの理由が要る
    let (err, text) = call(&m, "epic_close", json!({"epic_id": id, "note":"確認した"}));
    assert!(err && text.contains(&format!("#{id}.3")), "{text}");
    let (err, _) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "note":"確認した", "drop_open_tasks":"今回は不要"}),
    );
    assert!(!err);
    let t3 = m.board.get_task(id, 3).unwrap();
    assert_eq!(t3.state, TaskState::Dropped);
    assert!(t3.result.contains("今回は不要"));
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Done);
    let (err, _) = call(&m, "epic_close", json!({"epic_id": id}));
    assert!(err, "二度は閉じられない");
}

/// Epic を作り、Epic Agent の役のサーバーを返す（同じ DB）。
fn epic_with(criteria: Value) -> (Server, i64) {
    let s = with_projects();
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"目標","goal":"g","criteria":criteria,"priority":"high"}),
    );
    assert!(!err, "{text}");
    let id = s.board.list_epics().unwrap()[0].id;
    (
        Server {
            board: s.board,
            role: Role::Worker { epic_id: id },
            peers: None,
            root: None,
            seen: Default::default(),
        },
        id,
    )
}

fn as_main(s: Server) -> Server {
    Server {
        role: Role::Main,
        ..s
    }
}

fn as_worker(s: Server, epic_id: i64) -> Server {
    Server {
        role: Role::Worker { epic_id },
        ..s
    }
}

#[test]
fn epic_create_needs_criteria_and_takes_priority() {
    let s = with_projects();
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g"}),
    );
    assert!(err, "完了条件が要る");
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"],"priority":"urgent"}),
    );
    assert!(err, "優先度は 3 つのどれか");
    let (w, id) = epic_with(json!(["a", "b"]));
    let e = w.board.get_epic(id).unwrap();
    assert_eq!(e.priority, ccc2_board::Priority::High);
    assert_eq!(w.board.list_criteria(id).unwrap().len(), 2);
    let m = as_main(w);
    let (err, text) = call(
        &m,
        "epic_update",
        json!({"epic_id": id, "priority":"low","title":"新しい"}),
    );
    assert!(!err, "{text}");
    let e = m.board.get_epic(id).unwrap();
    assert_eq!(
        (e.priority, e.title.as_str()),
        (ccc2_board::Priority::Low, "新しい")
    );
    let (err, _) = call(&m, "epic_update", json!({"epic_id": id}));
    assert!(err, "変える項目が無い");
}

#[test]
fn closing_checks_criteria_and_waives_with_reason() {
    let (w, id) = epic_with(json!(["テストが通る", "文書を直す"]));
    // 足した条件は Epic Agent に知らせる
    let m = as_main(w);
    let (err, _) = call(
        &m,
        "criterion_add",
        json!({"epic_id": id, "text":"速くなる"}),
    );
    assert!(!err);
    assert!(
        m.board
            .pending_outbox()
            .unwrap()
            .iter()
            .any(|o| o.text.contains("速くなる"))
    );
    let w = as_worker(m, id);
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"x","criteria":[{"criterion":1,"met":true,"note":"通った"},{"criterion":2,"met":false,"note":"時間切れ"}]}),
    );
    assert!(err && text.contains("3"), "条件 3 の結果が無い: {text}");
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"x","criteria":[
            {"criterion":1,"met":true,"note":"通った"},
            {"criterion":2,"met":false,"note":"時間切れ"},
            {"criterion":3,"met":true,"note":"2 倍"}]}),
    );
    assert!(!err, "{text}");
    let m = as_main(w);
    let report = m.board.pending_main_notifications().unwrap();
    assert!(
        report[0].body.contains("完了条件: 2/3"),
        "{}",
        report[0].body
    );
    // 満たしていない条件があると閉じられない・理由が要る
    let (err, text) = call(&m, "epic_close", json!({"epic_id": id}));
    assert!(err && text.contains("文書を直す"), "{text}");
    let (err, _) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "waive":[{"criterion":2,"reason":" "}]}),
    );
    assert!(err);
    let (err, _) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "waive":[{"criterion":9,"reason":"x"}]}),
    );
    assert!(err);
    let (err, text) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "waive":[{"criterion":2,"reason":"別の Epic でやる"}]}),
    );
    assert!(!err, "{text}");
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Done);
    let c = &m.board.list_criteria(id).unwrap()[1];
    assert_eq!(
        (c.state, c.note.as_str()),
        (ccc2_board::CriterionState::Waived, "別の Epic でやる")
    );

    // 開き直すと待機に戻り、理由が Epic Agent に届く
    let (err, _) = call(&m, "epic_reopen", json!({"epic_id": id}));
    assert!(err, "理由が要る");
    let (err, text) = call(
        &m,
        "epic_reopen",
        json!({"epic_id": id, "reason":"文書も直す"}),
    );
    assert!(!err && text.contains("前の Change に足されます"), "{text}");
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Pending);
    assert!(
        m.board
            .pending_outbox()
            .unwrap()
            .iter()
            .any(|o| o.text.contains("文書も直す"))
    );
    let (err, _) = call(&m, "epic_reopen", json!({"epic_id": id, "reason":"x"}));
    assert!(err, "完了していない Epic は開き直せない");
}

#[test]
fn main_retries_a_failed_or_cancelled_epic_in_the_same_worktree() {
    let (w, id) = epic_with(json!(["c"]));
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().display().to_string();
    w.board
        .set_epic_workdir(id, &wt, Some("ccc/x/epic-1"), Some("r"))
        .unwrap();
    call(&w, "task_add", json!({"title":"済んだ","goal":"g"}));
    call(&w, "task_add", json!({"title":"途中","goal":"g"}));
    let (err, text) = call(
        &w,
        "task_update",
        json!({"task":"1","state":"done","result":"確かめた"}),
    );
    assert!(!err, "{text}");
    let (err, _) = call(&w, "report_failed", json!({"reason":"依存が入らない"}));
    assert!(!err);
    let m = as_main(w);
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Failed);
    // 失敗は開き直しではなくやり直し
    let (err, text) = call(&m, "epic_reopen", json!({"epic_id": id, "reason":"x"}));
    assert!(err && text.contains("やり直せます"), "{text}");
    let (err, text) = call(
        &m,
        "epic_retry",
        json!({"epic_id": id, "reason":"依存は入れたので続けて"}),
    );
    assert!(!err && text.contains("ccc/x/epic-1"), "{text}");
    let e = m.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Pending);
    assert_eq!(e.workdir.as_deref(), Some(wt.as_str()));
    let brief = e.retry_brief.unwrap();
    assert!(
        brief.contains("依存が入らない") && brief.contains("依存は入れたので続けて"),
        "{brief}"
    );
    let tasks = m.board.list_tasks(id).unwrap();
    assert_eq!(tasks[0].state, ccc2_board::TaskState::Done);
    assert_eq!(tasks[1].state, ccc2_board::TaskState::Todo);
    // 中止した Epic も、理由なしでやり直せる
    let (err, _) = call(&m, "epic_cancel", json!({"epic_id": id}));
    assert!(!err);
    let (err, text) = call(&m, "epic_retry", json!({"epic_id": id}));
    assert!(!err, "{text}");
    assert!(
        m.board
            .get_epic(id)
            .unwrap()
            .retry_brief
            .unwrap()
            .contains("中止")
    );
    // 待機中（終わっていない）の Epic はやり直せない
    let (err, text) = call(&m, "epic_retry", json!({"epic_id": id}));
    assert!(err && text.contains("待機"), "{text}");
}

#[test]
fn tasks_wait_with_reason_and_artifacts_warn_inside_worktree() {
    let (w, id) = epic_with(json!(["c"]));
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().join("wt");
    std::fs::create_dir_all(wt.join("src")).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(&data, wt.join("data")).unwrap();
    w.board
        .set_epic_workdir(id, &wt.display().to_string(), Some("b"), Some("r"))
        .unwrap();
    call(&w, "task_add", json!({"title":"調べる","goal":"g"}));
    let (err, _) = call(&w, "task_update", json!({"task":"1","state":"waiting"}));
    assert!(err, "待ちには理由が要る");
    let (err, text) = call(
        &w,
        "task_update",
        json!({"task":"1","state":"waiting","wait_reason":"相談の答え","assignee":"sub-a",
               "handoff":{"next":"答えを見て決める"}}),
    );
    assert!(!err && text.contains("待ち"), "{text}");
    let t = w.board.get_task(id, 1).unwrap();
    assert_eq!(
        (t.wait_reason.as_str(), t.assignee.as_str()),
        ("相談の答え", "sub-a")
    );
    assert_eq!(t.handoff.next, "答えを見て決める");
    // worktree の中（共有するディレクトリの外）は消えると知らせる
    let inside = wt.join("src/out.txt").display().to_string();
    let (err, text) = call(
        &w,
        "artifact_add",
        json!({"kind":"file","location": inside}),
    );
    assert!(!err && text.contains("消えます"), "{text}");
    let shared = wt.join("data/out.csv").display().to_string();
    let (_, text) = call(
        &w,
        "artifact_add",
        json!({"kind":"data","location": shared}),
    );
    assert!(!text.contains("消えます"), "{text}");
    let (_, text) = call(
        &w,
        "artifact_add",
        json!({"kind":"pr","location":"https://example.com/pr/1"}),
    );
    assert!(!text.contains("消えます"), "{text}");
    let (err, _) = call(&w, "artifact_add", json!({"kind":"thing","location":"x"}));
    assert!(err);
    assert_eq!(w.board.list_artifacts(id).unwrap().len(), 3);
}

#[test]
fn epic_agent_requests_a_review_and_main_relays_the_result() {
    let (w, id) = epic_with(json!(["画面ができている"]));
    let (err, text) = call(
        &w,
        "task_add",
        json!({"title":"一覧の画面","goal":"一覧が出る"}),
    );
    assert!(!err, "{text}");
    // web: http(s) の URL だけ
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"web","url":"file:///etc/passwd","note":"見て"}),
    );
    assert!(err, "{text}");
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"web","url":"http://127.0.0.1:5173/","note":"一覧の並びを見てほしい"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("止めないで"), "{text}");
    let (_, detail) = call(&w, "my_epic", json!({}));
    assert!(detail.contains("レビュー #1 [レビュー待ち]"), "{detail}");
    assert!(detail.contains("人間のレビュー待ち"), "{detail}");

    // files: 無いファイルは受け付けない。相対パスは作業ディレクトリから
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"files","files":["no-such-file.md"],"note":"読んで"}),
    );
    assert!(err && text.contains("/src/web/no-such-file.md"), "{text}");
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("design.md");
    std::fs::write(&f, "# 設計").unwrap();
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"files","files":[f.to_str().unwrap()],"note":"方針を読んで"}),
    );
    assert!(!err, "{text}");

    // Main session には知らせが届き、全体の様子にも出る
    let main = as_main(w);
    let notes = main.board.pending_main_notifications().unwrap();
    assert!(notes.iter().any(|m| m.kind == MessageKind::Review));
    let (_, ov) = call(&main, "board_overview", json!({}));
    assert!(
        ov.contains("人間のレビュー待ち") && ov.contains("design.md"),
        "{ov}"
    );
    assert!(
        !ov.contains("127.0.0.1:5173"),
        "置き換えた依頼は出さない: {ov}"
    );

    // Main session が人間から聞いた結果を返す
    let (err, text) = call(
        &main,
        "review_resolve",
        json!({"review_id":2,"verdict":"changes_requested"}),
    );
    assert!(err, "差し戻しにはコメントが要る: {text}");
    let (err, text) = call(
        &main,
        "review_resolve",
        json!({"review_id":2,"verdict":"changes_requested","comment":"章立てを変えて"}),
    );
    assert!(!err, "{text}");
    let out = main.board.pending_outbox().unwrap();
    assert!(
        out.iter()
            .any(|o| o.target == format!("epic-{id}") && o.text.contains("章立てを変えて"))
    );
    let t = main.board.get_task(id, 1).unwrap();
    assert_eq!(t.state, ccc2_board::TaskState::Doing);
}

/// diff のレビュー: 基準は分岐元（無ければ base が要る）、消したファイルも入れられ、行ごとのコメントが Epic Agent に届く
#[test]
fn diff_review_narrows_to_since_the_last_review() {
    // 記録（golden）と比べない呼び出し（一時ディレクトリ・コミットの値が毎回変わるため）
    let raw = |s: &Server, name: &str, args: Value| -> (bool, String) {
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
            .unwrap();
        let res = &r["result"];
        (
            res["isError"].as_bool().unwrap_or(false),
            res["content"][0]["text"].as_str().unwrap_or("").to_string(),
        )
    };
    let git = |d: &std::path::Path, args: &[&str]| -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    git(d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join("a.md"), "一\n二\n三\n").unwrap();
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "init"]);
    let fork = git(d, &["rev-parse", "HEAD"]);
    let (w, id) = epic_with(json!(["文書が直っている"]));
    w.board
        .set_epic_workdir(id, &d.to_string_lossy(), Some("b"), Some(&fork))
        .unwrap();
    raw(
        &w,
        "task_add",
        json!({"title":"手引き","goal":"直っている"}),
    );
    let req = |extra: Value| {
        let mut a = json!({"task":"1","kind":"diff","files":["a.md"],"note":"見て"});
        for (k, v) in extra.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    };
    let (err, text) = raw(&w, "review_request", req(json!({"since":"last_review"})));
    assert!(err && text.contains("まだありません"), "{text}");
    let (err, text) = raw(
        &w,
        "review_request",
        req(json!({"since":"HEAD","base":"HEAD"})),
    );
    assert!(err, "since と base の両方: {text}");
    let (err, text) = raw(&w, "review_request", req(json!({"since":"no-such-rev"})));
    assert!(err && text.contains("見つかりません"), "{text}");

    // 1 回目: 範囲の指定なし（分岐元から、依頼の時点の作業ディレクトリまで）
    std::fs::write(d.join("a.md"), "一\n2\n三\n").unwrap();
    let (err, text) = raw(&w, "review_request", req(json!({})));
    assert!(!err, "{text}");
    let r1 = w.board.list_reviews(id).unwrap().remove(0);
    assert_eq!(r1.base.as_deref(), Some(fork.as_str()));
    assert!(!r1.narrowed());
    let snap1 = r1.head.clone().unwrap();
    assert_eq!(snap1.len(), 40, "作業ディレクトリをコミットに写す");
    assert_eq!(git(d, &["show", &format!("{snap1}:a.md")]), "一\n2\n三");
    assert_eq!(git(d, &["rev-parse", "HEAD"]), fork, "ブランチは動かさない");
    assert!(
        r1.head_note
            .as_deref()
            .unwrap()
            .contains("コミットしていない変更")
    );
    w.board
        .resolve_review(r1.id, false, "三も直して", "human")
        .unwrap();

    // 2 回目: 前回のレビューの時点から
    std::fs::write(d.join("a.md"), "一\n2\n3\n").unwrap();
    let (err, text) = raw(&w, "review_request", req(json!({"since":"last_review"})));
    assert!(!err, "{text}");
    assert!(
        text.contains(&format!("前回のレビュー #{} の時点", r1.id)),
        "{text}"
    );
    let r2 = w.board.list_reviews(id).unwrap().remove(0);
    assert_eq!(r2.base.as_deref(), Some(snap1.as_str()));
    assert_eq!(r2.fork_base.as_deref(), Some(fork.as_str()));
    assert!(r2.narrowed());
    let snap2 = r2.head.unwrap();
    let diff = git(d, &["diff", &snap1, &snap2, "--", "a.md"]);
    assert!(
        diff.contains("-三") && diff.contains("+3") && !diff.contains("+2"),
        "{diff}"
    );

    // コミットを起点に、コミットを終点に（名前はコミットの値にして記録する）
    git(d, &["commit", "-qam", "直した"]);
    let (err, text) = raw(
        &w,
        "review_request",
        req(json!({"since":"HEAD~1","head":"HEAD"})),
    );
    assert!(!err, "{text}");
    let r3 = w.board.list_reviews(id).unwrap().remove(0);
    assert_eq!(r3.base.as_deref(), Some(fork.as_str()));
    assert_eq!(r3.head, Some(git(d, &["rev-parse", "HEAD"])));
    assert_eq!(r3.base_note.as_deref(), Some("指定したコミット HEAD~1"));
    assert!(!r3.narrowed(), "起点が分岐元と同じなら絞っていない");
}

#[test]
fn diff_review_carries_line_comments() {
    let (w, id) = epic_with(json!(["文書が直っている"]));
    let (err, text) = call(
        &w,
        "task_add",
        json!({"title":"手引き","goal":"直っている"}),
    );
    assert!(!err, "{text}");
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"diff","files":["docs/a.md"],"note":"文言の変更を見て"}),
    );
    assert!(
        err && text.contains("base"),
        "分岐元が分からなければ base が要る: {text}"
    );
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"diff","files":["../outside.md"],"base":"abc1234","note":"見て"}),
    );
    assert!(err, "作業ディレクトリの外: {text}");
    let (err, text) = call(
        &w,
        "review_request",
        json!({"task":"1","kind":"diff","files":["docs/a.md","src/removed.rs"],"base":"abc1234","head":"HEAD","note":"文言の変更を見て"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("行ごとのコメント"), "{text}");
    let r = w.board.get_review(1).unwrap();
    assert_eq!(r.kind, ccc2_board::ReviewKind::Diff);
    assert_eq!(
        r.files,
        vec!["/src/web/docs/a.md", "/src/web/src/removed.rs"]
    );
    assert_eq!(
        (r.base.as_deref(), r.head.as_deref()),
        (Some("abc1234"), Some("HEAD"))
    );

    // Main session が、人間がこの会話で言った行の指摘を返す
    let main = as_main(w);
    let (err, text) = call(
        &main,
        "review_resolve",
        json!({"review_id":1,"verdict":"changes_requested","line_comments":[
            {"file":"docs/a.md","line":3,"text":"「選ぶ」にそろえて"},
            {"file":"src/removed.rs","line":10,"old":true,"text":"これは残して"}
        ]}),
    );
    assert!(
        !err,
        "行ごとのコメントがあれば全体のコメントは無くてよい: {text}"
    );
    let out = main.board.pending_outbox().unwrap();
    let msg = &out
        .iter()
        .find(|o| o.target == format!("epic-{id}"))
        .unwrap()
        .text;
    assert!(msg.contains("- docs/a.md:3: 「選ぶ」にそろえて"), "{msg}");
    assert!(
        msg.contains("- src/removed.rs:10（変更前）: これは残して"),
        "{msg}"
    );
    let (_, detail) = call(&main, "epic_get", json!({"epic_id": id}));
    assert!(detail.contains("docs/a.md:3"), "{detail}");
    let (err, text) = call(
        &main,
        "review_resolve",
        json!({"review_id":1,"verdict":"approved","line_comments":[{"file":"a"}]}),
    );
    assert!(err, "{text}");
}

/// bundle_propose は mode（pr / merge）を選べる。既定は pr。stack_status に mode と基準のブランチが出る
#[test]
fn bundle_propose_chooses_pr_or_merge() {
    let s = with_projects();
    let c = s
        .board
        .add_change(&ccc2_board::NewChange {
            epic_id: None,
            repo: "/src/web".into(),
            branch: "ccc/b/epic-1".into(),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: "cid".into(),
            title: "x".into(),
            base_branch: "main".into(),
        })
        .unwrap();
    s.board.set_meta("stack.base:/src/web", "main").unwrap();
    let (err, text) = call(
        &s,
        "bundle_propose",
        json!({"repo":"/src/web","change_ids":[c.id],"title":"t"}),
    );
    assert!(!err && text.contains("PR 用のブランチ"), "{text}");
    let (err, text) = call(
        &s,
        "bundle_propose",
        json!({"repo":"/src/web","change_ids":[c.id],"title":"t","mode":"merge"}),
    );
    assert!(
        !err && text.contains("マージ") && text.contains("承認を待ちます"),
        "{text}"
    );
    let bs = s.board.list_bundles().unwrap();
    assert_eq!(bs[0].mode, ccc2_board::BundleMode::Merge);
    assert_eq!(bs[1].mode, ccc2_board::BundleMode::Pr);
    let (err, _) = call(
        &s,
        "bundle_propose",
        json!({"repo":"/src/web","change_ids":[c.id],"title":"t","mode":"push"}),
    );
    assert!(err);
    let (_, text) = call(&s, "stack_status", json!({}));
    assert!(
        text.contains("mode=merge") && text.contains("/src/web: main"),
        "{text}"
    );
}

/// Task の covers で Epic の完了条件を覆うと、report_done で書かなくても Task の結果で埋まる
#[test]
fn task_results_fill_the_report() {
    let (w, id) = epic_with(json!(["A が動く", "B が動く"]));
    let (err, text) = call(
        &w,
        "task_add",
        json!({"title":"A","goal":"A のテストが通る","covers":[1]}),
    );
    assert!(!err, "{text}");
    let (err, _) = call(&w, "task_add", json!({"title":"x","goal":"g","covers":[5]}));
    assert!(err, "無い完了条件");
    let (_, detail) = call(&w, "my_epic", json!({}));
    assert!(
        detail.contains("完了条件: A のテストが通る")
            && detail.contains("満たす Epic の完了条件: 1"),
        "{detail}"
    );
    let (err, text) = call(
        &w,
        "task_update",
        json!({"task":"1","state":"done","result":"cargo test a が通った"}),
    );
    assert!(
        !err && text.contains("完了条件 1 は Task の結果から埋まる"),
        "{text}"
    );
    // 条件 2 は覆う Task が無いので書く必要がある
    let (err, text) = call(&w, "report_done", json!({"summary":"できた"}));
    assert!(err && text.contains('2'), "{text}");
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":2,"met":true,"note":"手で確かめた"}]}),
    );
    assert!(!err, "{text}");
    let c = w.board.list_criteria(id).unwrap();
    assert_eq!(c[0].state, ccc2_board::CriterionState::Met);
    assert!(c[0].note.contains("cargo test a が通った"), "{}", c[0].note);
}

/// Epic をまとめる方針は人間の好みなので、Main 向けの指示とツール説明には書かず、決まりごと（アカウント共通の最初の内容）に置く。
/// Epic Agent 向けには Task を大きめに切る方針
#[test]
fn instructions_ask_for_coarse_epics_and_tasks() {
    assert!(
        ccc2_board::memory::DEFAULT_COMMON_RULES[0]
            .contains("同じ Project の内容なら基本 1 つの Epic にまとめ")
    );
    let tools = crate::tools::list(&Role::Main);
    let create = tools.iter().find(|t| t["name"] == "epic_create").unwrap();
    let d = create["description"].as_str().unwrap();
    assert!(
        !d.contains("基本 1 つの Epic にまとめる") && d.contains("決まりごと"),
        "{d}"
    );
    // 古い Change・要らない Change は取り下げる
    let drop = tools.iter().find(|t| t["name"] == "change_drop").unwrap();
    assert!(
        drop["description"]
            .as_str()
            .unwrap()
            .contains("すでに同じ内容が基準のブランチに取り込まれている古い Change")
    );
    assert_eq!(
        drop["inputSchema"]["required"],
        json!(["change_id", "reason"])
    );
    let tools = crate::tools::list(&Role::Worker { epic_id: 1 });
    let add = tools.iter().find(|t| t["name"] == "task_add").unwrap();
    assert!(
        add["description"]
            .as_str()
            .unwrap()
            .contains("大きめに切る")
    );
    assert_eq!(add["inputSchema"]["required"], json!(["title", "goal"]));
}

/// stack_status は Bundle を先に並べ、含まれる Change をその下に入れ子にする。Change 側には所属する Bundle が出る。
/// bundle_retry は失敗した Bundle を同じ番号のまま承認待ちに戻す（新しい Bundle は作らない）
#[test]
fn stack_status_nests_changes_under_bundles_and_retries_failed_bundles() {
    let s = with_projects();
    let mk = |id: &str, title: &str| {
        s.board
            .add_change(&ccc2_board::NewChange {
                epic_id: None,
                repo: "/src/web".into(),
                branch: format!("ccc/b/{id}"),
                base_rev: "a".into(),
                head_rev: "b".into(),
                change_id: id.into(),
                title: title.into(),
                base_branch: "main".into(),
            })
            .unwrap()
    };
    let c1 = mk("c1", "一つ目");
    let c2 = mk("c2", "二つ目");
    let _c3 = mk("c3", "三つ目");
    let (err, _) = call(
        &s,
        "bundle_propose",
        json!({"repo":"/src/web","change_ids":[c1.id, c2.id],"title":"まとめ","mode":"merge"}),
    );
    assert!(!err);
    let (_, text) = call(&s, "stack_status", json!({}));
    let bundle_at = text.find("bundle #1").unwrap();
    let change_head = text.find("## 上の Bundle に入っていない Change").unwrap();
    assert!(bundle_at < change_head, "Bundle が先: {text}");
    assert!(
        text.contains(
            "bundle #1 [提案中] まとめ mode=merge branch=-\n  - change #1 [積み上げ中] 一つ目"
        ) && text.contains("\n  - change #2 [積み上げ中] 二つ目"),
        "{text}"
    );
    // Change の行は 1 回だけ（Bundle の下に入れ子にしたものは、下の一覧に繰り返さない）
    assert_eq!(text.matches("change #1 ").count(), 1, "{text}");
    assert_eq!(text.matches("change #2 ").count(), 1, "{text}");
    assert!(
        text.contains("三つ目 (repo /src/web, branch ccc/b/c3, 基準 main) bundles=なし"),
        "{text}"
    );

    // 失敗していないものは再挑戦できない
    let (err, _) = call(&s, "bundle_retry", json!({"bundle_id": 1}));
    assert!(err);
    s.board
        .fail_bundle(
            1,
            ccc2_board::BundleFailure::Dirty,
            "未コミットの変更で中止",
        )
        .unwrap();
    let (_, text) = call(&s, "stack_status", json!({}));
    assert!(text.contains("失敗の理由=未コミットの変更"), "{text}");
    let (err, text) = call(&s, "bundle_retry", json!({"bundle_id": 1}));
    assert!(!err && text.contains("承認待ちに戻しました"), "{text}");
    let bs = s.board.list_bundles().unwrap();
    assert_eq!(bs.len(), 1, "新しい Bundle は作らない");
    assert_eq!(bs[0].id, 1);
    assert_eq!(bs[0].state, ccc2_board::BundleState::Proposed);
    let (_, text) = call(&s, "stack_status", json!({}));
    assert!(text.contains("前回の失敗の理由=未コミットの変更"), "{text}");

    // 衝突したままの Change を含むと断る
    s.board
        .fail_bundle(1, ccc2_board::BundleFailure::Conflict, "衝突")
        .unwrap();
    s.board.set_change_conflict(c2.id, Some("a.txt")).unwrap();
    let (err, text) = call(&s, "bundle_retry", json!({"bundle_id": 1}));
    assert!(err && text.contains("change_resolve"), "{text}");
}

/// 決まりごと: 共通とアカウントの両方を一覧でき、書けるのはアカウントの分だけ。短期の記憶は足して消せる
#[test]
fn rules_and_memos_for_main() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let common =
        ccc2_board::CommonRules::open(&ccc2_board::memory::common_rules_path(root)).unwrap();
    common
        .add("共通の約束", ccc2_board::RuleTarget::Main)
        .unwrap();
    common
        .add("Epic Agent への約束", ccc2_board::RuleTarget::Epic)
        .unwrap();
    let s = Server {
        board: Board::open_in_memory().unwrap(),
        role: Role::Main,
        peers: None,
        root: Some(root.to_path_buf()),
        seen: Default::default(),
    };
    let (err, text) = call(
        &s,
        "rules",
        json!({"action": "add", "text": "target/ は片付けてよい"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("a1") && text.contains("共通の約束"), "{text}");
    // 一覧に渡す先が出る（Epic Agent にだけ渡すものも、渡す先つきで見える）
    assert!(text.contains("（渡す先: Main）共通の約束"), "{text}");
    assert!(
        text.contains("（渡す先: Epic Agent）Epic Agent への約束"),
        "{text}"
    );
    // 自分で変えた分は知らせない印
    let fp = s.board.get_meta(ccc2_board::memory::RULES_ACK_KEY).unwrap();
    let want = ccc2_board::memory::rules_fingerprint(
        &common.list().unwrap(),
        &s.board.list_rules().unwrap(),
    );
    assert_eq!(fp, Some(want.to_string()));
    let (err, text) = call(
        &s,
        "rules",
        json!({"action": "edit", "id": "a1", "text": "target/ と node_modules/"}),
    );
    assert!(!err && text.contains("node_modules"), "{text}");
    // 共通は書けない
    let c1 = format!("c{}", common.list().unwrap()[0].id);
    let (err, text) = call(&s, "rules", json!({"action": "remove", "id": c1}));
    assert!(err && text.contains("画面"), "{text}");
    assert_eq!(
        common.list().unwrap().len(),
        ccc2_board::memory::DEFAULT_COMMON_RULES.len() + 2
    );
    let (err, _) = call(&s, "rules", json!({"action": "remove", "id": 1}));
    assert!(!err);
    assert!(s.board.list_rules().unwrap().is_empty());

    let (err, text) = call(
        &s,
        "memo",
        json!({"action": "add", "text": "起動し直した後に X をする"}),
    );
    assert!(!err && text.contains("m1"), "{text}");
    // 直すのは edit 1 回で済み、結果は変えた 1 件と件数だけ（一覧は list）
    let (err, text) = call(
        &s,
        "memo",
        json!({"action": "edit", "id": "m1", "text": "起動し直した後に Y をする"}),
    );
    assert!(
        !err && text.contains("m1 を直しました: 起動し直した後に Y をする")
            && text.contains("1 件"),
        "{text}"
    );
    assert_eq!(
        s.board.list_memos().unwrap()[0].text,
        "起動し直した後に Y をする"
    );
    let (err, text) = call(&s, "memo", json!({"action": "add", "text": "Z を確かめる"}));
    assert!(
        !err && !text.contains("Y をする") && text.contains("2 件"),
        "{text}"
    );
    let (_, text) = call(&s, "memo", json!({"action": "list"}));
    assert!(
        text.contains("Y をする") && text.contains("Z を確かめる"),
        "{text}"
    );
    let (err, text) = call(&s, "memo", json!({"action": "remove", "id": "m1"}));
    assert!(
        !err && text.contains("m1 を消しました") && text.contains("1 件"),
        "{text}"
    );

    // 道具の説明と指示に、人間の承諾が要ることが書いてある
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}))
        .unwrap();
    let rules = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "rules")
        .unwrap();
    assert!(
        rules["description"]
            .as_str()
            .unwrap()
            .contains("人間が承諾・指示したときだけ")
    );

    // Epic Agent には出さない
    let w = server(
        Board::open_in_memory().unwrap(),
        Role::Worker { epic_id: 1 },
    );
    let r = w
        .handle(&json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}))
        .unwrap();
    assert!(
        !r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "rules" || t["name"] == "memo")
    );
}

/// 返す文の固定（golden）のため、ほかのテストで通らない道具と、いろいろな状態の Epic が並ぶ一覧を通す。
#[test]
fn golden_manual_epic_notes_and_overview() {
    let s = with_projects();
    let p = s.board.list_projects().unwrap()[0].id;
    let manual = s
        .board
        .create_epic(&ccc2_board::NewEpic::manual(p))
        .unwrap()
        .id;
    call(
        &s,
        "epic_create",
        json!({"project":"web","title":"急ぎ","goal":"g","criteria":["a","b"],"priority":"high"}),
    );
    call(
        &s,
        "epic_create",
        json!({"project":"infra","title":"遠く","goal":"g","criteria":["c"],"priority":"low"}),
    );
    call(&s, "note", json!({"text":"全体のメモ"}));
    call(&s, "note", json!({"epic_id": manual, "text":"Epic のメモ"}));
    call(&s, "note", json!({}));

    let w = as_worker(s, manual);
    call(&w, "epic_define", json!({}));
    call(
        &w,
        "epic_define",
        json!({"title":"白紙から","goal":"人間と決めた目的","criteria":["一つ目"," ","二つ目"]}),
    );
    call(&w, "report_done", json!({"summary":"x"}));
    call(&w, "task_add", json!({"title":"下調べ","goal":"分かる"}));
    call(&w, "report_progress", json!({"text":"半分"}));
    call(
        &w,
        "report_progress",
        json!({"text":"Task の途中","task":"1"}),
    );
    call(&w, "report_progress", json!({"text":"x","task":"7"}));
    call(&w, "report_progress", json!({}));
    call(
        &w,
        "review_request",
        json!({"task":"1","kind":"image","note":"見て"}),
    );
    call(&w, "my_epic", json!({}));
    let other = as_worker(as_main(w), manual + 1);
    call(&other, "epic_define", json!({"title":"x"}));

    let m = as_main(other);
    call(&m, "board_overview", json!({}));
    call(&m, "epic_get", json!({"epic_id": manual}));
    call(&m, "epic_get", json!({"epic_id": manual + 1}));
    call(&m, "project_list", json!({}));
    call(&m, "stack_status", json!({}));
}

/// 書き込みを途中で失敗させるための、ファイルの Task Board と別の接続。
/// （golden の記録を増やさないよう、道具は `tools::call` で直接呼ぶ）
fn board_on_file() -> (tempfile::TempDir, std::path::PathBuf, Board) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let board = Board::open(&path).unwrap();
    (dir, path, board)
}

/// 表 `table` への INSERT を必ず失敗させるトリガーを作る（`None` なら消す）。
fn fail_inserts(path: &std::path::Path, table: Option<&str>) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch("DROP TRIGGER IF EXISTS test_fail").unwrap();
    if let Some(t) = table {
        c.execute_batch(&format!(
            "CREATE TRIGGER test_fail BEFORE INSERT ON {t} BEGIN SELECT RAISE(ABORT, 'テストで失敗させる'); END;"
        ))
        .unwrap();
    }
}

/// Epic について書き込まれうるものをまとめて見る（失敗の前後で変わっていないことを確かめる）。
fn snapshot(b: &Board, id: i64) -> String {
    let e = b.get_epic(id).unwrap();
    format!(
        "{:?} {:?} {:?} {:?} {:?} {} {} {}",
        e.state,
        e.summary,
        b.list_tasks(id)
            .unwrap()
            .iter()
            .map(|t| (t.seq, t.state, t.result.clone()))
            .collect::<Vec<_>>(),
        b.list_criteria(id)
            .unwrap()
            .iter()
            .map(|c| (c.seq, c.state, c.note.clone()))
            .collect::<Vec<_>>(),
        b.list_artifacts(id).unwrap().len(),
        b.recent_messages(10_000).unwrap().len(),
        b.pending_main_notifications().unwrap().len(),
        b.pending_outbox().unwrap().len(),
    )
}

fn running_epic(b: &Board, criteria: &[&str]) -> i64 {
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            criteria: criteria.iter().map(|c| c.to_string()).collect(),
            ..NewEpic::new("t", "g")
        })
        .unwrap();
    b.set_epic_state(t.id, EpicState::Running).unwrap();
    t.id
}

#[test]
fn epic_close_leaves_nothing_when_a_write_fails() {
    let (_dir, path, b) = board_on_file();
    let id = running_epic(&b, &["a", "b"]);
    let w = Role::Worker { epic_id: id };
    tools::call(
        &b,
        &Seen::default(),
        &w,
        "task_add",
        &json!({"title":"x","goal":"g"}),
    )
    .unwrap();
    b.report_criteria(
        id,
        &[
            ccc2_board::CriterionResult {
                seq: 1,
                met: true,
                note: "ok".into(),
            },
            ccc2_board::CriterionResult {
                seq: 2,
                met: false,
                note: "まだ".into(),
            },
        ],
    )
    .unwrap();
    let args = json!({"epic_id": id, "drop_open_tasks":"要らない", "waive":[{"criterion":2,"reason":"後で"}]});
    let before = snapshot(&b, id);
    // 最後の書き込み（閉じた記録）で失敗させる → 見送り・Task の取り下げ・Epic の状態も残らない
    fail_inserts(&path, Some("messages"));
    let r = tools::call(&b, &Seen::default(), &Role::Main, "epic_close", &args);
    assert!(r.is_err(), "{r:?}");
    assert_eq!(snapshot(&b, id), before);
    assert_eq!(b.get_epic(id).unwrap().state, EpicState::Running);
    // 失敗の原因が無くなれば、同じ呼び出しで閉じられる
    fail_inserts(&path, None);
    tools::call(&b, &Seen::default(), &Role::Main, "epic_close", &args).unwrap();
    assert_eq!(b.get_epic(id).unwrap().state, EpicState::Done);
    assert_eq!(b.list_tasks(id).unwrap()[0].state, TaskState::Dropped);
    assert_eq!(
        b.list_criteria(id).unwrap()[1].state,
        ccc2_board::CriterionState::Waived
    );
}

#[test]
fn report_done_leaves_nothing_when_a_write_fails() {
    let (_dir, path, b) = board_on_file();
    let id = running_epic(&b, &["a"]);
    let w = Role::Worker { epic_id: id };
    let args = json!({
        "summary":"できた",
        "criteria":[{"criterion":1,"met":true,"note":"確かめた"}],
        "artifacts":[{"kind":"file","location":"/srv/out.txt"}]
    });
    let before = snapshot(&b, id);
    // 途中（成果）で失敗させる → 先に書いた完了条件の結果も残らない
    fail_inserts(&path, Some("artifacts"));
    assert!(tools::call(&b, &Seen::default(), &w, "report_done", &args).is_err());
    assert_eq!(snapshot(&b, id), before);
    // 最後（Main session への報告）で失敗させる → 成果・Epic の結果と状態も残らない
    fail_inserts(&path, Some("messages"));
    assert!(tools::call(&b, &Seen::default(), &w, "report_done", &args).is_err());
    assert_eq!(snapshot(&b, id), before);
    assert_eq!(b.get_epic(id).unwrap().state, EpicState::Running);
    fail_inserts(&path, None);
    tools::call(&b, &Seen::default(), &w, "report_done", &args).unwrap();
    assert_eq!(b.get_epic(id).unwrap().state, EpicState::Reported);
    assert_eq!(b.list_artifacts(id).unwrap().len(), 1);
    assert_eq!(b.pending_main_notifications().unwrap().len(), 1);
}

/// ccc2 の外の worktree（サブエージェントのものなど）は、ccc2 が見つけて知らせたものだけ path で消すよう頼める。
#[test]
fn stray_worktree_cleanup_by_path() {
    let s = server(Board::open_in_memory().unwrap(), Role::Main);
    // まだ見つかっていない
    let (err, text) = call(&s, "worktree_cleanup", json!({}));
    assert!(!err, "{text}");
    let (err, _) = call(
        &s,
        "worktree_cleanup",
        json!({"path": "/src/web/.claude/worktrees/agent-1"}),
    );
    assert!(err, "知らせていないものは消せない");
    s.board
        .set_stray_worktrees(&[ccc2_board::StrayWorktree {
            path: "/src/web/.claude/worktrees/agent-1".into(),
            repo: "/src/web".into(),
            branch: Some("worktree-agent-1".into()),
            head: Some("abc".into()),
            epic_id: None,
            safe: false,
            problems: vec!["コミットされていない変更が 1 件あります（a.txt）".into()],
            size: 1024,
            ignored: 0,
        }])
        .unwrap();
    let (err, text) = call(&s, "worktree_cleanup", json!({}));
    assert!(!err && text.contains("agent-1"), "{text}");
    let (err, text) = call(
        &s,
        "worktree_cleanup",
        json!({"path": "/src/web/.claude/worktrees/agent-1"}),
    );
    assert!(!err, "{text}");
    assert_eq!(
        s.board.stray_removal_requests().unwrap(),
        vec!["/src/web/.claude/worktrees/agent-1".to_string()]
    );
}

/// 人間が Epic Agent を止めている間、Main の指示は保留されることが Main に伝わる
#[test]
fn instructions_to_a_stopped_epic_agent_are_held() {
    let s = with_projects();
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(!err);
    let id = s.board.list_epics().unwrap()[0].id;
    let agent = s.board.get_epic(id).unwrap().agent_name();
    s.board.hold_agent(&agent).unwrap();
    let (_, text) = call(&s, "epic_get", json!({"epic_id": id}));
    assert!(text.contains("人間が Epic Agent を止めています"), "{text}");
    let (err, text) = call(&s, "epic_instruct", json!({"epic_id": id, "text":"続けて"}));
    assert!(!err && text.contains("届きません"), "{text}");
    s.board.release_agent(&agent).unwrap();
    let (_, text) = call(&s, "epic_instruct", json!({"epic_id": id, "text":"続けて"}));
    assert_eq!(text, "指示を送りました。");
}

/// epic_get(view=full) が Epic の情報（goal・完了条件と根拠・Task の全部の欄・成果物・再開の情報・やり取り）を
/// 欠かさず持つかを確かめる。根拠が Task の結果の写しなら、その Task の結果が Task の節にあればよい。
fn assert_full_has_everything(b: &Board, id: i64, text: &str) {
    let t = b.get_epic(id).unwrap();
    assert!(text.contains(t.goal.trim()), "goal: {text}");
    let tasks = b.list_tasks(id).unwrap();
    for c in b.list_criteria(id).unwrap() {
        assert!(
            text.contains(&format!("- {}. [{}] {}", c.seq, c.state.label(), c.text)),
            "完了条件 {}: {text}",
            c.seq
        );
        let by: Vec<&ccc2_board::Task> = tasks
            .iter()
            .filter(|x| x.state != TaskState::Dropped && x.covers.contains(&c.seq))
            .collect();
        if !by.is_empty() && c.note == ccc2_board::Task::results_note(&by) {
            for x in by {
                assert!(
                    text.contains(&x.label()),
                    "根拠の Task {}: {text}",
                    x.label()
                );
            }
        } else if !c.note.is_empty() {
            assert!(
                text.contains(&c.note.replace('\n', " ")),
                "根拠 {}: {text}",
                c.note
            );
        }
    }
    if let Some(s) = &t.summary {
        assert!(text.contains(s.as_str()), "結果: {text}");
    }
    for x in &tasks {
        assert!(
            text.contains(&format!(
                "- {} [{}] {}",
                x.label(),
                x.state.label(),
                x.title
            )),
            "Task {}: {text}",
            x.label()
        );
        for v in [&x.goal, &x.result, &x.detail, &x.wait_reason, &x.assignee] {
            assert!(
                text.contains(&v.replace('\n', " ")),
                "Task の欄 {v}: {text}"
            );
        }
        for (_, v) in x.handoff.fields() {
            assert!(text.contains(v.trim()), "Task の handoff {v}: {text}");
        }
    }
    for a in b.list_artifacts(id).unwrap() {
        assert!(
            text.contains(&a.location) && text.contains(&a.note),
            "成果物: {text}"
        );
    }
    for (_, v) in t.handoff.fields() {
        assert!(text.contains(v.trim()), "handoff {v}: {text}");
    }
    let summary = t.summary.unwrap_or_default();
    for m in b.messages_for_epic(id).unwrap() {
        assert!(
            text.contains(&format!("msg #{} ", m.id)),
            "msg #{}: {text}",
            m.id
        );
        let body = m.body.strip_prefix(summary.as_str()).unwrap_or(&m.body);
        assert!(text.contains(body), "msg #{} の本文: {text}", m.id);
    }
}

/// epic_get: 完了の確認用の短い形（view=review）と、全部の形（view=full。既定）。
/// どちらも完了条件の根拠の写し・結果の重なり・「## 目的」の二重をなくす
#[test]
fn epic_get_review_is_short_and_full_keeps_everything() {
    let s = with_projects();
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"速くする","goal":"## 目的\n一覧の表示を速くする\n\n## 注意\n見た目は変えない",
               "criteria":["テストが通る","文書を直す","速くなる"]}),
    );
    assert!(!err, "{text}");
    let id = s.board.list_epics().unwrap()[0].id;
    let w = as_worker(s, id);
    for (title, covers, detail) in [
        ("テスト", 1, "単体テストを足す"),
        ("文書", 2, "README"),
        ("計測", 3, ""),
    ] {
        let (err, text) = call(
            &w,
            "task_add",
            json!({"title": title, "goal": format!("{title}が済む"), "covers": [covers], "detail": detail}),
        );
        assert!(!err, "{text}");
    }
    let upd = |task: &str, v: Value| {
        let mut v = v;
        v["task"] = json!(task);
        let (err, text) = call(&w, "task_update", v);
        assert!(!err, "{text}");
    };
    upd(
        "1",
        json!({"state":"done","result":"cargo test が通った","assignee":"sub-a",
               "handoff":{"done":"テストを足した","notes":"遅いテストに注意"}}),
    );
    upd(
        "2",
        json!({"state":"dropped","result":"文書は別の Epic で直す"}),
    );
    upd("3", json!({"state":"done","result":"2 倍速くなった"}));
    let (err, _) = call(
        &w,
        "epic_handoff",
        json!({"done":"全部済んだ","next":"なし"}),
    );
    assert!(!err);
    let (err, _) = call(
        &w,
        "artifact_add",
        json!({"kind":"file","location":"/src/web/bench.txt","note":"計測の結果"}),
    );
    assert!(!err);
    let (err, _) = call(&w, "ask", json!({"question":"文書は後回しでよいか"}));
    assert!(!err);
    let q = w.board.pending_main_notifications().unwrap()[0].id;
    let m = as_main(w);
    let (err, _) = call(
        &m,
        "answer",
        json!({"message_id": q, "text": "よい。文書は次の Epic でまとめて直すので、この Epic では取り下げてかまわない。その旨を Task の結果と完了の報告の根拠に書いておくこと"}),
    );
    assert!(!err);
    let w = as_worker(m, id);
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"一覧を 2 倍速くした","result_path":"/src/web/report.md",
               "criteria":[{"criterion":2,"met":false,"note":"文書は取り下げた（次の Epic）"}]}),
    );
    assert!(!err, "{text}");
    // my_epic にも重なりの除去が入る（見出しの二重・根拠の写し・報告の繰り返し）
    let (_, mine) = call(&w, "my_epic", json!({}));
    assert_eq!(mine.matches("## 目的").count(), 1, "{mine}");
    assert!(
        mine.contains("Task #1.1 の結果で満たした") && !mine.contains("Task #1.1「テスト」: "),
        "{mine}"
    );
    assert!(mine.contains("（要約は「結果」の節と同じ）"), "{mine}");

    let m = as_main(w);
    let (err, review) = call(&m, "epic_get", json!({"epic_id": id, "view": "review"}));
    assert!(!err, "{review}");
    // 確認に要るもの: 満たしていない条件と根拠・Task の状態と結果（取り下げを含む）・成果物・報告
    assert!(
        review.contains("[満たしていない] 文書を直す — 文書は取り下げた（次の Epic）"),
        "{review}"
    );
    assert!(
        review.contains("[満たした] テストが通る — Task #1.1 の結果で満たした"),
        "{review}"
    );
    assert!(
        review.contains("[取りやめ] 文書") && review.contains("文書は別の Epic で直す"),
        "{review}"
    );
    assert!(
        review.contains("2 倍速くなった") && review.contains("/src/web/bench.txt"),
        "{review}"
    );
    assert!(review.contains("（詳細: /src/web/report.md）"), "{review}");
    assert!(
        review.contains("文書は後回しでよいか"),
        "相談の本文: {review}"
    );
    // 省くもの: goal・Task の内容と再開の情報・Main 自身の答えの本文（1 行に縮める）
    assert!(!review.contains("一覧の表示を速くする"), "{review}");
    assert!(
        !review.contains("遅いテストに注意") && !review.contains("全部済んだ"),
        "{review}"
    );
    assert!(!review.contains("単体テストを足す"), "{review}");
    assert!(
        review.contains("msg #3 [回答] main: よい。")
            && !review.contains("完了の報告の根拠に書いておくこと"),
        "{review}"
    );
    // 2 回目は、前に読んだ後のやり取りだけ
    let w = as_worker(m, id);
    let (err, _) = call(&w, "report_progress", json!({"text":"追加で確かめた"}));
    assert!(!err);
    let m = as_main(w);
    let (_, again) = call(&m, "epic_get", json!({"epic_id": id, "view": "review"}));
    assert!(
        again.contains("追加で確かめた") && !again.contains("文書は後回しでよいか"),
        "{again}"
    );
    assert!(
        again.contains("までの") && again.contains("件は省略"),
        "{again}"
    );
    // 全部の形は、今までの情報を欠かさず持つ（重なりを除いて）
    let (_, full) = call(&m, "epic_get", json!({"epic_id": id}));
    assert_eq!(full.matches("## 目的").count(), 1, "{full}");
    assert_full_has_everything(&m.board, id, &full);
    let (_, full2) = call(&m, "epic_get", json!({"epic_id": id, "view": "full"}));
    assert_eq!(full, full2);
    assert!(review.chars().count() < full.chars().count());
    // 見送った条件と理由は確認用の形にも出る
    let (err, text) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "waive":[{"criterion":2,"reason":"次の Epic で直す"}]}),
    );
    assert!(!err, "{text}");
    let (_, review) = call(&m, "epic_get", json!({"epic_id": id, "view": "review"}));
    assert!(
        review.contains("[見送り] 文書を直す — 次の Epic で直す"),
        "{review}"
    );
    let (err, _) = call(&m, "epic_get", json!({"epic_id": id, "view": "short"}));
    assert!(err);
}

/// stack_status(state=all) は、すべての Bundle・Change の番号・状態・タイトル・ブランチ・基準・衝突・失敗の理由と結果を持つ。
/// 既定の形は片付いていないものだけ（失敗した Bundle の理由・衝突は必ず出る）で、終わったものは件数だけ
#[test]
fn stack_status_all_keeps_every_bundle_and_change() {
    let s = with_projects();
    let mk = |id: &str| {
        s.board
            .add_change(&ccc2_board::NewChange {
                epic_id: None,
                repo: "/src/web".into(),
                branch: format!("ccc/b/{id}"),
                base_rev: "a".into(),
                head_rev: "b".into(),
                change_id: id.into(),
                title: format!("{id} の変更"),
                base_branch: "main".into(),
            })
            .unwrap()
    };
    let merged = mk("old");
    let dropped = mk("gone");
    let open = mk("open");
    let conflict = mk("clash");
    let in_failed = mk("retry");
    let bundle = |ids: Vec<i64>, title: &str| {
        s.board
            .propose_bundle(&ccc2_board::NewBundle {
                repo: "/src/web".into(),
                title: title.into(),
                note: String::new(),
                change_ids: ids,
                mode: ccc2_board::BundleMode::Pr,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap()
    };
    let done = bundle(vec![merged.id], "済んだもの");
    s.board
        .set_bundle_state(
            done.id,
            ccc2_board::BundleState::Merged,
            Some("pr/1"),
            Some("マージした"),
        )
        .unwrap();
    s.board
        .set_change_state(merged.id, ccc2_board::ChangeState::Merged, None)
        .unwrap();
    s.board.drop_change(dropped.id, "要らない", "main").unwrap();
    let failed = bundle(vec![in_failed.id], "やり直すもの");
    s.board
        .fail_bundle(
            failed.id,
            ccc2_board::BundleFailure::Dirty,
            "未コミットの変更で中止",
        )
        .unwrap();
    s.board
        .set_change_conflict(conflict.id, Some("src/a.rs"))
        .unwrap();

    let (_, short) = call(&s, "stack_status", json!({}));
    let (_, all) = call(&s, "stack_status", json!({"state": "all"}));
    for c in s.board.list_changes().unwrap() {
        let line = format!(
            "change #{} [{}] {} (repo {}, branch {}, 基準 {})",
            c.id,
            c.state.label(),
            c.title,
            c.repo,
            c.branch,
            c.base_branch
        );
        assert!(all.contains(&line), "{line}: {all}");
        if let Some(x) = &c.conflict {
            assert!(all.contains(&format!("⚠ 衝突: {x}")), "{all}");
            assert!(
                short.contains(&format!("⚠ 衝突: {x}")),
                "衝突は既定の形にも出る: {short}"
            );
        }
        // 片付いていないものは既定の形にも出る
        assert_eq!(
            short.contains(&line),
            c.state.is_open() || c.conflict.is_some(),
            "{line}: {short}"
        );
    }
    for b in s.board.list_bundles().unwrap() {
        assert!(
            all.contains(&format!(
                "bundle #{} [{}] {} mode=pr",
                b.id,
                b.state.label(),
                b.title
            )),
            "{all}"
        );
        if let Some(f) = b.failure {
            assert!(all.contains(f.label()), "{all}");
        }
    }
    assert!(
        short.contains("失敗の理由=未コミットの変更")
            && short.contains("結果: 未コミットの変更で中止"),
        "失敗した Bundle の理由は既定の形にも出る: {short}"
    );
    assert!(!short.contains("済んだもの"), "{short}");
    assert!(
        short.contains("Bundle（マージ済み 1 件）")
            && short.contains("Change（取り込み済み 1 件・取り下げ 1 件）"),
        "{short}"
    );
    assert!(all.contains("/src/web: main") && short.contains("/src/web: main"));
    assert!(short.chars().count() < all.chars().count());
    // 状態の名前・件数で絞れる
    let (_, merged_only) = call(&s, "stack_status", json!({"state": "merged"}));
    assert!(
        merged_only.contains("済んだもの") && !merged_only.contains("やり直すもの"),
        "{merged_only}"
    );
    let (_, one) = call(&s, "stack_status", json!({"state": "all", "limit": 1}));
    assert!(one.contains(&format!("change #{} ", in_failed.id)), "{one}");
    assert!(
        !one.contains(&format!("change #{} ", open.id)) || one.matches("change #").count() <= 2,
        "{one}"
    );
    let (err, _) = call(&s, "stack_status", json!({"state": "nope"}));
    assert!(err);
}

/// bundle_propose は Epic の番号でも呼べる（その Epic の積み上げ中の Change を入れる）。積む前は断る
#[test]
fn bundle_propose_by_epic_ids() {
    let s = with_projects();
    let (_, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    let id = s.board.list_epics().unwrap()[0].id;
    let (err, text) = call(&s, "bundle_propose", json!({"epic_ids":[id],"title":"t"}));
    assert!(err && text.contains("まだ"), "閉じる前: {text}");
    s.board.set_epic_state(id, EpicState::Done).unwrap();
    let (err, text) = call(&s, "bundle_propose", json!({"epic_ids":[id],"title":"t"}));
    assert!(err && text.contains("まだ積んでいません"), "積む前: {text}");
    let c = s
        .board
        .add_change(&ccc2_board::NewChange {
            epic_id: Some(id),
            repo: "/src/web".into(),
            branch: "ccc/b/epic-1".into(),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: "cid".into(),
            title: "x".into(),
            base_branch: "main".into(),
        })
        .unwrap();
    let (err, text) = call(&s, "bundle_propose", json!({"epic_ids":[id],"title":"t"}));
    assert!(!err, "{text}");
    let b = &s.board.list_bundles().unwrap()[0];
    assert_eq!(b.change_ids, vec![c.id]);
    assert_eq!(b.repo, "/src/web");
    // change_ids と同じ Bundle ができる（重なりは 1 つにする）
    let (err, text) = call(
        &s,
        "bundle_propose",
        json!({"repo":"/src/web","change_ids":[c.id],"epic_ids":[id],"title":"t"}),
    );
    assert!(!err, "{text}");
    assert_eq!(s.board.list_bundles().unwrap()[0].change_ids, vec![c.id]);
    let (err, _) = call(&s, "bundle_propose", json!({"title":"t"}));
    assert!(err);
}

/// board_overview の終わった Epic は既定 5 件で、finished で増やせる
#[test]
fn board_overview_limits_finished_epics() {
    let s = with_projects();
    for i in 0..7 {
        let (err, _) = call(
            &s,
            "epic_create",
            json!({"project":"web","title":format!("済み{i}"),"goal":"g","criteria":["c"]}),
        );
        assert!(!err);
    }
    for t in s.board.list_epics().unwrap() {
        s.board.set_epic_state(t.id, EpicState::Done).unwrap();
    }
    let (_, text) = call(&s, "board_overview", json!({}));
    assert_eq!(text.matches("[完了] 済み").count(), 5, "{text}");
    assert!(
        text.contains("ほか 2 件は省略") && text.contains("finished"),
        "{text}"
    );
    let (_, text) = call(&s, "board_overview", json!({"finished": 10}));
    assert_eq!(text.matches("[完了] 済み").count(), 7, "{text}");
    assert!(!text.contains("省略"), "{text}");
    let (err, _) = call(&s, "board_overview", json!({"finished": "many"}));
    assert!(err);
}

/// server instructions は短い案内だけ（使い方の説明の正は、ccc2 が起動のときに渡す役割の説明）
#[test]
fn server_instructions_point_to_the_role_description() {
    for role in [Role::Main, Role::Worker { epic_id: 1 }] {
        let s = server(Board::open_in_memory().unwrap(), role);
        let r = s
            .handle(&json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}))
            .unwrap();
        let text = r["result"]["instructions"].as_str().unwrap();
        assert!(text.contains("役割の説明"), "{text}");
        assert!(text.chars().count() < 200, "{text}");
    }
}

#[test]
fn project_create_makes_a_local_project_and_refuses_with_reasons() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().to_path_buf();
    let ccc2_root = base.join("ccc2home");
    std::fs::create_dir_all(ccc2_root.join("accounts")).unwrap();
    let web = base.join("web");
    std::fs::create_dir(&web).unwrap();
    let mut s = server(Board::open_in_memory().unwrap(), Role::Main);
    s.root = Some(ccc2_root.clone());
    let d = |p: &std::path::Path| p.display().to_string();

    // 道具の一覧にある（Main session だけ）
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    assert!(
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "project_create")
    );

    // 名前とディレクトリで作る。画面と同じ既定値で、Main session が作ったと記録され、対象の Project になる
    let (err, text) = call(&s, "project_create", json!({"name":"web","dir": d(&web)}));
    assert!(!err, "{text}");
    let p = s.board.find_project("web").unwrap();
    assert!(p.by_main());
    assert_eq!(p.dir, d(&web));
    assert!(p.shared.is_empty() && p.cleanup.is_empty() && p.instructions.is_empty());
    assert!(!p.auto_cleanup_off);
    assert_eq!(s.board.main_focus().unwrap().unwrap().0.id, p.id);
    // 画面から作ったものは人間が作ったもの
    let other = base.join("other");
    std::fs::create_dir(&other).unwrap();
    let h = s
        .board
        .create_project(&NewProject {
            name: "other".into(),
            dir: d(&other),
            ..Default::default()
        })
        .unwrap();
    assert!(!h.by_main());

    // 作れないときは理由を返して作らない
    let n = s.board.list_projects().unwrap().len();
    let refuse = |args: Value, why: &str| {
        let (err, text) = call(&s, "project_create", args);
        assert!(err, "{text}");
        assert!(text.contains(why), "「{why}」が無い: {text}");
    };
    let fresh = base.join("fresh");
    refuse(json!({"name":"WEB","dir": d(&fresh)}), "既にあります");
    refuse(
        json!({"name":"web2","dir": format!("{}/", d(&web))}),
        "Project「web」が使っています",
    );
    refuse(
        json!({"name":"fresh","dir": d(&fresh)}),
        "ディレクトリがありません",
    );
    assert!(!fresh.exists());
    refuse(json!({"name":"rel","dir":"rel/x"}), "絶対パス");
    refuse(
        json!({"name":"dots","dir": format!("{}/../web", d(&web))}),
        ". や ..",
    );
    refuse(json!({"name":"root","dir":"/"}), "ルートやホーム");
    refuse(
        json!({"name":"inside","dir": d(&ccc2_root.join("accounts"))}),
        "ccc2 の保存場所",
    );
    refuse(
        json!({"name":"deep","dir": d(&base.join("no/such")),"create_dir":true}),
        "すぐ上のディレクトリがありません",
    );
    let file = base.join("file.txt");
    std::fs::write(&file, "x").unwrap();
    refuse(json!({"name":"file","dir": d(&file)}), "ファイルです");
    refuse(
        json!({"name":"remote","dir":"~/x","host":"dev"}),
        "リモート",
    );
    refuse(
        json!({"name":"a b","dir": d(&fresh),"create_dir":true}),
        "空白",
    );
    assert!(!fresh.exists(), "断るときはディレクトリを作らない");
    assert_eq!(s.board.list_projects().unwrap().len(), n);

    // create_dir=true なら作る。git_init=true なら git init と最初のコミットまで
    let (err, text) = call(
        &s,
        "project_create",
        json!({"name":"fresh","dir": d(&fresh),"create_dir":true,"git_init":true}),
    );
    if err && text.contains("git commit") {
        // git の名前が設定されていない環境では最初のコミットが失敗する（理由を返し、Project は作らない）
        assert!(s.board.find_project("fresh").is_err());
        return;
    }
    assert!(!err, "{text}");
    assert!(fresh.join(".git").is_dir());
    let log = std::process::Command::new("git")
        .args(["log", "--oneline"])
        .current_dir(&fresh)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&log.stdout).contains("最初のコミット"));
    assert!(s.board.find_project("fresh").unwrap().by_main());
}
