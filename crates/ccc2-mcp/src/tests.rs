use super::*;
use crate::Peers;
use ccc2_board::{Board, EpicState, MessageKind, NewEpic, NewProject, TaskState};

/// 連携の無いサーバー（ほかのテストのファイルからも使う）。
pub(crate) fn server_for(board: Board, role: Role) -> Server {
    server(board, role)
}

/// 連携の無いサーバー。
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
fn epic_workspace_flag_via_create_update_and_shown() {
    let s = with_projects();
    let (err, text) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"],"workspace":true}),
    );
    assert!(!err, "{text}");
    let id = s.board.list_epics().unwrap()[0].id;
    assert!(s.board.get_epic(id).unwrap().workspace);
    // epic_get に印が出る（my_epic も同じ epic_detail で出す）
    let (_, text) = call(&s, "epic_get", json!({"epic_id": id}));
    assert!(text.contains("- workspace: 使う"), "{text}");
    // epic_update で外す
    let (err, text) = call(
        &s,
        "epic_update",
        json!({"epic_id": id, "workspace": false}),
    );
    assert!(!err && text.contains("workspace を使わない"), "{text}");
    assert!(!s.board.get_epic(id).unwrap().workspace);
    let (_, text) = call(&s, "epic_get", json!({"epic_id": id}));
    assert!(!text.contains("- workspace:"), "{text}");
    // 印を付けなければ使わない
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"y","goal":"g","criteria":["c"]}),
    );
    assert!(!err);
    assert!(!s.board.list_epics().unwrap()[0].workspace);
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
        chat_db: None,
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
            held: false,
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
            held: false,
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
    // 状態は stack_status にも出る（既定の形では件数だけ、state=all で行が出る）・二度は取り下げられない
    let (_, st) = call(&s, "stack_status", json!({}));
    assert!(
        !st.contains("[取り下げ]") && st.contains("省略したもの: 取り下げ 1 件"),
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
    // （Epic Agent が動いている確認待ち。いなければ待機に戻る: instructing_a_reported_epic_whose_agent_stopped_…）
    w.board
        .set_epic_agent(id, Some(&w.board.get_epic(id).unwrap().agent_name()))
        .unwrap();
    let m = Server {
        board: w.board,
        role: Role::Main,
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: None,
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
            chat_db: None,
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
    assert!(!err && text.contains("前の成果に足されます"), "{text}");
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

/// 完了の報告に残った「人間が決めること」は、1 件ごとに人間の答えか見送る理由を付けないと閉じられない。
#[test]
fn open_decisions_block_closing_until_answered_or_waived() {
    let (w, id) = epic_with(json!(["テストが通る"]));
    // 書き方の誤りは断る（何を決めるかが無い・種類が違う）
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"通った"}],
               "open_decisions":[{"text":" "}]}),
    );
    assert!(err && text.contains("text"), "{text}");
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"通った"}],
               "open_decisions":[{"kind":"maybe","text":"x"}]}),
    );
    assert!(err && text.contains("kind"), "{text}");
    assert!(w.board.list_decisions(id).unwrap().is_empty());
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"通った"}],
               "open_decisions":[
                   {"text":"次に試す設定","options":"A / B","recommend":"A（速い）","refs":"Task #1.1"},
                   {"kind":"unverified","text":"直し abc1234 を流し直していない","refs":"abc1234"}]}),
    );
    assert!(!err && text.contains("人間が決めること 2 件"), "{text}");
    let ds = w.board.list_decisions(id).unwrap();
    assert_eq!(ds.len(), 2);
    assert_eq!(ds[1].kind, ccc2_board::DecisionKind::Unverified);
    let m = as_main(w);
    // 完了の知らせに件数と中身が出る
    let report = m.board.pending_main_notifications().unwrap();
    let body = &report[0].body;
    assert!(
        body.contains("人間が決めること 2 件")
            && body.contains("D1. [決めること] 次に試す設定 / 選択肢: A / B / 推し: A（速い）")
            && body.contains("D2. [試し直していない直し]"),
        "{body}"
    );
    // 確認用の形にも出る
    let (_, text) = call(&m, "epic_get", json!({"epic_id": id, "view":"review"}));
    assert!(
        text.contains("## 人間が決めること（2 件・残り 2 件）") && text.contains("D2."),
        "{text}"
    );
    // 残っていれば断り、form で人間に確かめるよう案内する
    let (err, text) = call(&m, "epic_close", json!({"epic_id": id}));
    assert!(
        err && text.contains("2 件残っています") && text.contains("form"),
        "{text}"
    );
    // 1 件だけでは閉じられない・中身が無い・両方・無い番号は断る
    let (err, text) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "decisions":[{"decision":1,"answer":"A にする（F3）"}]}),
    );
    assert!(
        err && text.contains("D2") && !text.contains("D1."),
        "{text}"
    );
    for bad in [
        json!([{"decision":1}]),
        json!([{"decision":1,"answer":"A","waive":"x"}]),
        json!([{"decision":1,"answer":" "}]),
        json!([{"decision":9,"answer":"A"}]),
    ] {
        let (err, text) = call(&m, "epic_close", json!({"epic_id": id, "decisions": bad}));
        assert!(err, "{text}");
    }
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Reported);
    // 1 件ごとに答えか見送る理由を付ければ閉じられる（"D2" の形の番号も読む）
    let (err, text) = call(
        &m,
        "epic_close",
        json!({"epic_id": id, "decisions":[
            {"decision":1,"answer":"A にする（F3）"},
            {"decision":"D2","waive":"次の Epic で流し直す"}]}),
    );
    assert!(!err, "{text}");
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Done);
    let ds = m.board.list_decisions(id).unwrap();
    assert_eq!(
        ds.iter()
            .map(|d| (d.state, d.resolution.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (ccc2_board::DecisionState::Answered, "A にする（F3）"),
            (ccc2_board::DecisionState::Waived, "次の Epic で流し直す"),
        ]
    );
    let closed = m.board.messages_for_epic(id).unwrap();
    assert!(
        closed
            .last()
            .unwrap()
            .body
            .contains("人間が決めること D1 の答え: A にする（F3）"),
        "{:?}",
        closed.last()
    );
}

/// 報告し直すと、前の報告の未決のものは今回の分で置き換わる。欄の無い報告の Epic は今までどおり閉じられる。
#[test]
fn re_reporting_replaces_open_decisions_and_reports_without_them_close_as_before() {
    let (w, id) = epic_with(json!(["テストが通る"]));
    let done = |decisions: Value| {
        json!({"summary":"できた","criteria":[{"criterion":1,"met":true,"note":"通った"}],
               "open_decisions": decisions})
    };
    let (err, text) = call(&w, "report_done", done(json!([{"text":"どちらにするか"}])));
    assert!(!err, "{text}");
    // 報告した Epic Agent は動いている（いなければ epic_instruct は待機に戻して起こし直す）
    w.board
        .set_epic_agent(id, Some(&w.board.get_epic(id).unwrap().agent_name()))
        .unwrap();
    let m = as_main(w);
    let (err, text) = call(
        &m,
        "epic_instruct",
        json!({"epic_id": id, "text":"人間は B と答えた。B で進めて"}),
    );
    assert!(!err, "{text}");
    let w = as_worker(m, id);
    // B で進めて決めることが無くなった報告（欄を書かない）
    let (err, text) = call(
        &w,
        "report_done",
        json!({"summary":"B でやった","criteria":[{"criterion":1,"met":true,"note":"通った"}]}),
    );
    assert!(!err && !text.contains("人間が決めること"), "{text}");
    assert!(w.board.list_decisions(id).unwrap().is_empty());
    let m = as_main(w);
    let (err, text) = call(&m, "epic_close", json!({"epic_id": id}));
    assert!(!err, "{text}");
    assert_eq!(m.board.get_epic(id).unwrap().state, EpicState::Done);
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
            .contains("人間が「マージしない」と決めた確認待ちのもの")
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
        chat_db: None,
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
    // 渡す先を「すべて」にする（本文は省ける）。Epic Agent・両方は選べない
    let (err, text) = call(
        &s,
        "rules",
        json!({"action": "edit", "id": "a1", "target": "all"}),
    );
    assert!(
        !err && text
            .contains("[a1]（渡す先: すべて（サブエージェントにも））target/ と node_modules/"),
        "{text}"
    );
    let (err, text) = call(
        &s,
        "rules",
        json!({"action": "add", "text": "x", "target": "both"}),
    );
    assert!(err && text.contains("main か all"), "{text}");
    let (err, text) = call(&s, "rules", json!({"action": "edit", "id": "a1"}));
    assert!(err && text.contains("text か target"), "{text}");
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
    assert!(text.starts_with("指示を送信待ちに入れました。"), "{text}");
}

/// 終わった Epic への epic_instruct は送信待ちに入れず、記録にだけ残し、開き直し・やり直しができるかを返す
/// （docs/ccc2-finished-epic-input.md）。開き直した後は今どおり送信待ちに入る
#[test]
fn instructions_to_a_finished_epic_are_recorded_but_not_queued() {
    let s = with_projects();
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(!err);
    let id = s.board.list_epics().unwrap()[0].id;
    let before = s.board.pending_outbox().unwrap().len();
    s.board.set_epic_state(id, EpicState::Done).unwrap();
    let (err, text) = call(
        &s,
        "epic_instruct",
        json!({"epic_id": id, "text":"もう一つ"}),
    );
    assert!(err, "{text}");
    assert!(
        text.contains("は完了で")
            && text.contains("送信待ちに入れず")
            && text.contains("開き直して"),
        "{text}"
    );
    assert_eq!(s.board.pending_outbox().unwrap().len(), before);
    let m = s.board.messages_for_epic(id).unwrap().pop().unwrap();
    assert_eq!(m.kind, MessageKind::Instruction);
    assert_eq!(m.body, "もう一つ");
    // 中止はやり直しを促す
    s.board.set_epic_state(id, EpicState::Cancelled).unwrap();
    let (err, text) = call(
        &s,
        "epic_instruct",
        json!({"epic_id": id, "text":"もう一つ"}),
    );
    assert!(
        err && text.contains("は中止で") && text.contains("やり直"),
        "{text}"
    );
    // 開き直した Epic には今どおり送信待ちに入る
    s.board.set_epic_state(id, EpicState::Done).unwrap();
    s.board.reopen_epic_by(id, "human", "続き").unwrap();
    let (err, text) = call(&s, "epic_instruct", json!({"epic_id": id, "text":"続けて"}));
    assert!(
        !err && text.starts_with("指示を送信待ちに入れました。"),
        "{text}"
    );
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
    let long = "長".repeat(150);
    let (err, _) = call(
        &w,
        "report_progress",
        json!({"text": format!("追加で確かめた\n2 行目の詳しい説明\n{long}")}),
    );
    assert!(!err);
    let m = as_main(w);
    let (_, again) = call(&m, "epic_get", json!({"epic_id": id, "view": "review"}));
    assert!(
        again.contains("追加で確かめた") && !again.contains("文書は後回しでよいか"),
        "{again}"
    );
    // 連絡（progress）は最初の行だけ（Epic #222 の A9）。全部の形には全文が残る
    assert!(!again.contains("2 行目の詳しい説明"), "{again}");
    assert!(
        again.contains("までの") && again.contains("件は省略"),
        "{again}"
    );
    // 全部の形は、今までの情報を欠かさず持つ（重なりを除いて）
    let (_, full) = call(&m, "epic_get", json!({"epic_id": id}));
    assert_eq!(full.matches("## 目的").count(), 1, "{full}");
    assert!(
        full.contains("2 行目の詳しい説明") && full.contains(&long),
        "{full}"
    );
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

/// 道具を呼ぶ（golden に記録しない。コミットの値が実行のたびに変わるもの）。
pub(crate) fn call_raw(s: &Server, name: &str, args: Value) -> (bool, String) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
        .unwrap();
    let res = &r["result"];
    (
        res["isError"].as_bool().unwrap_or(false),
        res["content"][0]["text"].as_str().unwrap_or("").to_string(),
    )
}

/// 同じ名前のブランチ（main・feat/x）を持つ 2 つの Project で、ほかの Project の Epic・Change を結び付けない
/// （feature_list の木・削除の断り・マージされた後の後継への付け替え）。
#[test]
fn same_branch_names_in_two_projects_are_not_mixed() {
    let tmp = tempfile::tempdir().unwrap();
    let git = |repo: &std::path::Path, args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    };
    let board = Board::open_in_memory().unwrap();
    let mut ps = vec![];
    for name in ["demo-a", "demo-b"] {
        let repo = tmp.path().join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        git(&repo, &["branch", "feat/x"]);
        git(&repo, &["branch", "feat/y"]);
        let p = board
            .create_project(&NewProject {
                name: name.into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        board
            .set_project_branching(
                p.id,
                Some("main"),
                true,
                ccc2_board::PrMergeMethod::Squash,
                "",
            )
            .unwrap();
        ps.push((p, repo));
    }
    let s = server(board, Role::Main);
    for (p, _) in &ps {
        for name in ["feat/x", "feat/y"] {
            let (err, text) = call_raw(
                &s,
                "feature_create",
                json!({"project": p.name, "name": name}),
            );
            assert!(!err, "{text}");
        }
    }
    // demo-a の Epic を main と feat/x に当て、feat/x には成果（Change）も積む
    let (pa, repo_a) = &ps[0];
    let on = |branch: &str| {
        s.board
            .create_epic(&NewEpic {
                project_id: Some(pa.id),
                cwd: pa.dir.clone(),
                base_branch: Some(branch.into()),
                ..NewEpic::new(format!("a on {branch}"), "g")
            })
            .unwrap()
    };
    let on_main = on("main");
    let on_x = on("feat/x");
    let ch = s
        .board
        .add_change(&ccc2_board::NewChange {
            epic_id: Some(on_x.id),
            repo: repo_a.canonicalize().unwrap().display().to_string(),
            branch: "ccc/x".into(),
            base_rev: "0".into(),
            head_rev: "1".into(),
            change_id: "c-a".into(),
            title: "a".into(),
            base_branch: "feat/x".into(),
            held: false,
        })
        .unwrap();
    // feature_list: demo-a には出て、demo-b には出ない
    let (_, a) = call_raw(&s, "feature_list", json!({"project":"demo-a"}));
    assert!(
        a.contains(&format!("#{}[", on_main.id))
            && a.contains(&format!("#{}[", on_x.id))
            && a.contains(&format!("成果 #{}[", ch.id)),
        "{a}"
    );
    let (_, b) = call_raw(&s, "feature_list", json!({"project":"demo-b"}));
    assert!(!b.contains(" Epic ") && !b.contains(" 成果 "), "{b}");
    let (_, all) = call_raw(&s, "feature_list", json!({}));
    let b_part = &all[all.find("## demo-b").unwrap()..];
    assert!(
        !b_part.contains(" Epic ") && !b_part.contains(" 成果 "),
        "{all}"
    );
    // 画面の木と同じ判定（Feature::targeted_by_*）
    let (pb, _) = &ps[1];
    let fb = s.board.project_feature(pb.id, "feat/x").unwrap().unwrap();
    let fa = s.board.project_feature(pa.id, "feat/x").unwrap().unwrap();
    let epics = s.board.list_epics().unwrap();
    assert!(!fb.targeted_by_epic(&on_x) && fa.targeted_by_epic(&on_x));
    assert!(!fb.targeted_by_change(&ch, &epics) && fa.targeted_by_change(&ch, &epics));
    // demo-b の feat/x は、demo-a の Epic に邪魔されずに削除できる
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-b","feature":"feat/x","state":"abandoned"}),
    );
    assert!(!err, "{text}");
    // 後継への付け替えは、その Project の Epic・Change だけを動かす
    // （demo-b の feat/y を付け替えても、demo-a から feat/y へ移した Epic は動かない）
    let fby = s.board.project_feature(pb.id, "feat/y").unwrap().unwrap();
    let on_b = s
        .board
        .create_epic(&NewEpic {
            project_id: Some(pb.id),
            cwd: pb.dir.clone(),
            base_branch: Some("feat/y".into()),
            ..NewEpic::new("b on feat/y", "g")
        })
        .unwrap();
    let (me, mc) = s.board.retarget(&fa, "feat/y").unwrap();
    assert_eq!((me, mc), (vec![on_x.id], vec![ch.id]));
    let (me, _) = s.board.retarget(&fby, "main").unwrap();
    assert_eq!(me, vec![on_b.id]);
    assert_eq!(
        s.board.get_epic(on_x.id).unwrap().base_branch.as_deref(),
        Some("feat/y"),
        "demo-b の付け替えで demo-a の Epic が動いた"
    );
}

/// Main session のフィーチャーブランチの道具: 作る・一覧・PR に出した（凍結）・Epic を当てる・マージされた・載せ替えの頼み。
/// 幹への直接のマージを許さない Project では、幹に当てた Epic を断る
#[test]
fn feature_tools_manage_branches_and_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "base"]);
    let board = Board::open_in_memory().unwrap();
    let p = board
        .create_project(&NewProject {
            name: "demo-web".into(),
            dir: repo.display().to_string(),
            ..Default::default()
        })
        .unwrap();
    board
        .set_project_branching(
            p.id,
            Some("main"),
            false,
            ccc2_board::PrMergeMethod::Squash,
            "",
        )
        .unwrap();
    let s = server(board, Role::Main);
    // 幹に当てた Epic は断る（当て先が無いときも）
    let (err, text) = call_raw(
        &s,
        "epic_create",
        json!({"project":"demo-web","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(
        err && text.contains("直接のマージを許していない") && text.contains("人間に聞き"),
        "{text}"
    );
    let (err, text) = call_raw(
        &s,
        "feature_create",
        json!({"project":"demo-web","name":"feat/chat"}),
    );
    assert!(
        !err && text.contains("手元にブランチを作りました"),
        "{text}"
    );
    // feat/chat に成果が入る
    git(&["checkout", "-q", "feat/chat"]);
    std::fs::write(repo.join("a.txt"), "1\nchat\n").unwrap();
    git(&["commit", "-q", "-am", "chat"]);
    git(&["checkout", "-q", "main"]);
    let (err, text) = call_raw(&s, "feature_list", json!({"project":"demo-web"}));
    assert!(!err, "{text}");
    assert!(
        text.contains("default ブランチへの直接のマージ: 許さない")
            && text.contains("- main [default]")
            && text.contains("  - feat/chat [作業中]"),
        "{text}"
    );
    let (err, text) = call_raw(
        &s,
        "epic_create",
        json!({"project":"demo-web","title":"x","goal":"g","criteria":["c"],"feature":"feat/chat"}),
    );
    assert!(
        !err && text.contains("当て先（分岐元・マージ先）は feat/chat"),
        "{text}"
    );
    // PR に出した → 凍結。新しい Epic は断り、レビュー対応だけ受ける
    // レビュー中（凍結）へは道具では切り替えない（ccc2 が PR を作ったときに自動で切り替える）
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"feat/chat","state":"in_review"}),
    );
    assert!(err && text.contains("自動で行います"), "{text}");
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"feat/chat","pr_number":19}),
    );
    assert!(!err, "{text}");
    let p = s.board.find_project("demo-web").unwrap();
    let f = s.board.project_feature(p.id, "feat/chat").unwrap().unwrap();
    let text = crate::features::mark_in_review(&s.board, &p, &f).unwrap();
    assert!(text.contains("レビュー待ち（凍結）"), "{text}");
    let (err, text) = call_raw(
        &s,
        "epic_create",
        json!({"project":"demo-web","title":"y","goal":"g","criteria":["c"],"feature":"feat/chat"}),
    );
    assert!(err && text.contains("子のフィーチャーブランチ"), "{text}");
    let (err, text) = call_raw(
        &s,
        "epic_create",
        json!({"project":"demo-web","title":"直し","goal":"g","criteria":["c"],"feature":"feat/chat","review_fix":true}),
    );
    assert!(!err, "{text}");
    // 子を作って次の作業を積む
    let (err, text) = call_raw(
        &s,
        "feature_create",
        json!({"project":"demo-web","name":"feat/next","parent":"feat/chat"}),
    );
    assert!(!err && text.contains("分岐元 feat/chat"), "{text}");
    let (_, text) = call_raw(&s, "feature_list", json!({"project":"demo-web"}));
    assert!(
        text.contains("    - feat/next [作業中]") && text.contains("PR #19"),
        "{text}"
    );
    // まだ main に入っていないのでマージ済みにできない（pull を頼む）
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"feat/chat","state":"merged"}),
    );
    assert!(err && text.contains("git pull"), "{text}");
    // squash でマージされた
    git(&["merge", "-q", "--squash", "feat/chat"]);
    git(&["commit", "-q", "-m", "chat (#19)"]);
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"feat/chat","state":"merged"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("feat/chat をマージ済みにしました") && text.contains("feat/next"),
        "{text}"
    );
    assert_eq!(
        s.board
            .list_meta(crate::features::RESTACK_REQUEST)
            .unwrap()
            .len(),
        1,
        "子の載せ替えを頼む"
    );
    let (_, text) = call_raw(&s, "feature_list", json!({"project":"demo-web"}));
    assert!(text.contains("マージ済み・削除 1 本は省略"), "{text}");
    let (_, text) = call_raw(
        &s,
        "feature_restack",
        json!({"project":"demo-web","feature":"feat/next"}),
    );
    assert!(text.contains("載せ替えるよう頼みました"), "{text}");
    // 削除: ブランチは消さずに canceled/<名前> へ付け替える（同じ名前があれば番号を付ける）
    for want in ["canceled/feat/old", "canceled/feat/old-2"] {
        let (err, text) = call_raw(
            &s,
            "feature_create",
            json!({"project":"demo-web","name":"feat/old"}),
        );
        assert!(!err, "{text}");
        let (err, text) = call_raw(
            &s,
            "feature_update",
            json!({"project":"demo-web","feature":"feat/old","state":"abandoned"}),
        );
        assert!(!err && text.contains(want), "{text}");
        let st = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["rev-parse", "--verify", "-q", &format!("refs/heads/{want}")])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "{want} がある");
    }
    // 戻す: 元の名前に付け直して作業中に。元の名前が使われていれば理由を返す
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"canceled/feat/old-2","state":"open"}),
    );
    assert!(!err && text.contains("feat/old に戻し"), "{text}");
    let (err, text) = call_raw(
        &s,
        "feature_update",
        json!({"project":"demo-web","feature":"canceled/feat/old","state":"open"}),
    );
    assert!(err && text.contains("戻せません"), "{text}");
    let (_, text) = call_raw(&s, "feature_list", json!({"project":"demo-web"}));
    assert!(text.contains("- feat/old [作業中]"), "{text}");
}

/// merge_approve: マージの確認待ちの成果をマージの順番待ちに入れる（確認待ちでないものは断る）
#[test]
fn merge_approve_moves_held_changes_to_the_queue() {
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
            held: true,
        })
        .unwrap();
    let (_, st) = call(&s, "stack_status", json!({}));
    assert!(st.contains("[マージの確認待ち] x"), "{st}");
    let (err, text) = call(&s, "merge_approve", json!({"change_id": c.id}));
    assert!(
        !err && text.contains("マージの順番待ちに入れました"),
        "{text}"
    );
    assert_eq!(
        s.board.get_change(c.id).unwrap().state,
        ccc2_board::ChangeState::Stacked
    );
    let (err, _) = call(&s, "merge_approve", json!({"change_id": c.id}));
    assert!(err, "確認待ちでないものは断る");
}

#[test]
fn main_withdraws_one_unsent_pr_draft() {
    use ccc2_board::{DraftKind, DraftState, GithubSettings, NewFeature, NewPrDraft};
    let s = with_projects();
    let b = &s.board;
    let p = b.list_projects().unwrap()[0].clone();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: p.dir.clone(),
            name: "feat/demo".into(),
            ..Default::default()
        })
        .unwrap();
    b.set_feature_pr_number(f.id, Some(34)).unwrap();
    let add = |kind: DraftKind, body: &str| {
        b.add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            kind: Some(kind),
            thread_id: (kind == DraftKind::Reply).then_some(1),
            title: "PR のタイトル（架空）".into(),
            body: body.into(),
            author: "epic-5".into(),
            ..Default::default()
        })
        .unwrap()
        .id
    };
    let old = add(DraftKind::Comment, "古いまとめ（架空）");
    let new = add(DraftKind::Comment, "新しいまとめ（架空）");
    let sent = add(DraftKind::Reply, "直しました（架空）");
    // 連携を入れていない Project の下書きは取り消さない
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": old, "reason": "x"}),
    );
    assert!(err && text.contains("連携を入れていません"), "{text}");
    b.set_project_github(
        p.id,
        &GithubSettings {
            enabled: true,
            replies: true,
            create_pr: true,
            ..Default::default()
        },
    )
    .unwrap();
    b.set_pr_draft_state(sent, DraftState::Sent, Some("https://example.invalid/c/1"))
        .unwrap();
    let (_, st) = call(
        &s,
        "pr_status",
        json!({"project": p.name, "feature": "feat/demo"}),
    );
    assert!(
        st.contains(&format!("承認待ちの下書き 2 件（#{old}・#{new}）")),
        "{st}"
    );
    // 理由は必須
    let (err, _) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": old, "reason": " "}),
    );
    assert!(err);
    // 1 件だけ取り消す
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": old, "reason": "書き直して古くなった"}),
    );
    assert!(!err && text.contains("残り 1 件"), "{text}");
    let d = b.get_pr_draft(old).unwrap();
    assert_eq!(d.state, DraftState::Dropped);
    assert!(d.result.unwrap().contains("書き直して古くなった"));
    assert_eq!(b.get_pr_draft(new).unwrap().state, DraftState::Draft);
    // 取り消し済み・送った・無い下書きは断る
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": old, "reason": "x"}),
    );
    assert!(err && text.contains("取り下げ済み"), "{text}");
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": sent, "reason": "x"}),
    );
    assert!(err && text.contains("送信済み"), "{text}");
    assert_eq!(b.get_pr_draft(sent).unwrap().state, DraftState::Sent);
    let (err, _) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": 999, "reason": "x"}),
    );
    assert!(err);
    // 承認済み（送っている途中）も断る
    b.approve_pr_drafts(f.id, &[new], false).unwrap();
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": new, "reason": "x"}),
    );
    assert!(err && text.contains("送っている途中"), "{text}");
    // PR の作成の下書きも取り消せる
    let create = add(DraftKind::Create, "説明（架空）");
    let (err, text) = call(
        &s,
        "pr_draft_withdraw",
        json!({"draft": create, "reason": "PR を作るのをやめた"}),
    );
    assert!(!err && text.contains("PR の作成の下書き #"), "{text}");
}

#[test]
fn main_reads_pr_comment_bodies_including_seen_ones() {
    use ccc2_board::{
        DraftKind, DraftState, GithubSettings, NewFeature, NewPrDraft, PrRead, ThreadIn, now_ms,
    };
    // 例はすべて架空のもの
    let s = with_projects();
    let b = &s.board;
    let p = b.list_projects().unwrap()[0].clone();
    b.set_project_github(
        p.id,
        &GithubSettings {
            enabled: true,
            replies: true,
            ..Default::default()
        },
    )
    .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: p.dir.clone(),
            name: "feat/demo".into(),
            ..Default::default()
        })
        .unwrap();
    b.set_feature_pr_number(f.id, Some(41)).unwrap();
    // まだ読んでいない
    let (err, text) = call(
        &s,
        "pr_comments",
        json!({"project": p.name, "feature": "feat/demo"}),
    );
    assert!(!err && text.contains("まだ読んでいません"), "{text}");
    let sent = b
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            kind: Some(DraftKind::Comment),
            body: "直しました（abc1234）".into(),
            author: "epic-5".into(),
            ..Default::default()
        })
        .unwrap()
        .id;
    b.set_pr_draft_state(sent, DraftState::Sent, Some("https://example.invalid/c/1"))
        .unwrap();
    let long = "長い説明の行です。".repeat(250);
    b.save_pr_read(&PrRead {
        feature_id: f.id,
        repo: "example-org/example-repo".into(),
        number: 41,
        state: "open".into(),
        title: "例の PR".into(),
        read_at: Some(now_ms() - 3 * 3600 * 1000),
        reviews: json!([
            {"id": 11, "author": "alice", "state": "CHANGES_REQUESTED", "body": "![must](https://example.invalid/must.png)\n\nエラーを握りつぶさないでください", "submitted_at": "2026-12-01T00:00:00Z"},
            {"id": 12, "author": "alice", "state": "COMMENTED", "body": "", "submitted_at": "2026-12-01T00:01:00Z"},
            {"id": 13, "author": "bob", "state": "COMMENTED", "body": "この値はどこから来ますか？", "submitted_at": "2026-12-02T00:00:00Z"},
            {"id": 14, "author": "carol", "state": "PENDING", "body": "書きかけ", "submitted_at": ""}
        ]),
        reviews_seen: 11,
        comments: json!([
            {"id": 501, "author": "dave", "body": "全体として良さそうです", "created_at": "2026-12-01T01:00:00Z"},
            {"id": 502, "author": "me", "body": "直しました（abc1234）", "created_at": "2026-12-01T02:00:00Z"},
            {"id": 503, "author": "ci-helper[bot]", "body": "テストは通りました", "created_at": "2026-12-02T01:00:00Z"},
            {"id": 504, "author": "erin", "body": long, "created_at": "2026-12-02T02:00:00Z"}
        ]),
        comments_seen: 501,
        ..Default::default()
    })
    .unwrap();
    let th = |node: &str, resolved: bool, comments: serde_json::Value| ThreadIn {
        node_id: node.into(),
        path: "src/lib.rs".into(),
        line: Some(12),
        resolved,
        outdated: false,
        can_reply: true,
        can_resolve: true,
        diff_hunk: "@@ -1 +1 @@\n-a\n+b".into(),
        comments,
    };
    b.sync_pr_threads(
        f.id,
        &[
            th(
                "T1",
                false,
                json!([{"id": 1001, "author": "alice", "body": "unwrap しないで", "created_at": "2026-12-01T00:00:30Z"}]),
            ),
            th(
                "T2",
                true,
                json!([
                    {"id": 1002, "author": "lint-helper[bot]", "body": "typo", "created_at": "2026-12-01T00:00:40Z"},
                    {"id": 1003, "author": "me", "body": "直しました", "created_at": "2026-12-01T03:00:00Z"}
                ]),
            ),
        ],
    )
    .unwrap();
    // 知らせた後に T1 へ返事が増えた
    b.mark_pr_threads_notified(f.id).unwrap();
    b.sync_pr_threads(
        f.id,
        &[th(
            "T1",
            false,
            json!([
                {"id": 1001, "author": "alice", "body": "unwrap しないで", "created_at": "2026-12-01T00:00:30Z"},
                {"id": 1004, "author": "alice", "body": "追記: expect も避けて", "created_at": "2026-12-02T03:00:00Z"}
            ]),
        )],
    )
    .unwrap();
    let (err, text) = call(
        &s,
        "pr_comments",
        json!({"project": p.name, "feature": "feat/demo"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("### r11 alice [変更を求める・既読]（2026-12-01T00:00:00Z）")
            && text.contains("### r13 bob [コメント・質問らしい（返事が要りそう）・新しい]")
            && !text.contains("### r12 ")
            && text.contains("書きかけのレビュー 1 件（carol）")
            && !text.contains("書きかけ\n")
            && text.contains("### c501 dave [感想・連絡など（直す指摘ではなさそう）・既読]")
            && text.contains("### c502 me [ccc2 が送った・既読]")
            && text.contains("### c503 ci-helper[bot] [bot・新しい]")
            && text.contains("（残り 250 文字。全文は item=c504 で読めます）")
            && text.contains("- alice [新しい]（2026-12-02T03:00:00Z）")
            && text.contains("- alice [既読]（2026-12-01T00:00:30Z）")
            && text.contains("（解決済み）（コメント 2 件）")
            && text.contains("- lint-helper[bot] [bot・既読]"),
        "{text}"
    );
    // 1 件だけ全文で
    let (err, text) = call(
        &s,
        "pr_comments",
        json!({"project": p.name, "feature": "feat/demo", "item": "c504"}),
    );
    assert!(
        !err && text.contains(&long) && !text.contains("残り"),
        "{text}"
    );
    let tid = b.pr_threads(f.id).unwrap()[0].id;
    let (err, text) = call(
        &s,
        "pr_comments",
        json!({"project": p.name, "feature": "feat/demo", "item": format!("t{tid}")}),
    );
    assert!(!err && text.contains("```diff\n@@ -1 +1 @@"), "{text}");
    // 種類を絞る
    let (_, text) = call(
        &s,
        "pr_comments",
        json!({"project": p.name, "feature": "feat/demo", "kind": "reviews"}),
    );
    assert!(text.contains("### r11") && !text.contains("### c501") && !text.contains("### t"));
    // 印の誤り・記録に無いもの・種類の誤り
    for (args, want) in [
        (json!({"item": "x1"}), "c<番号>"),
        (json!({"item": "c999"}), "記録にありません"),
        (json!({"kind": "all-of-it"}), "kind は"),
    ] {
        let mut a = json!({"project": p.name, "feature": "feat/demo"});
        a.as_object_mut()
            .unwrap()
            .extend(args.as_object().unwrap().clone());
        let (err, text) = call(&s, "pr_comments", a);
        assert!(err && text.contains(want), "{text}");
    }
}

#[test]
fn epic_agent_withdraws_only_its_own_unsent_pr_drafts() {
    use ccc2_board::{DraftKind, DraftState, FeatureState, GithubSettings, NewFeature, NewPrDraft};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let b = Board::open(&path).unwrap();
    let p = b
        .create_project(&NewProject {
            name: "web".into(),
            dir: "/src/web".into(),
            ..Default::default()
        })
        .unwrap();
    b.set_project_github(
        p.id,
        &GithubSettings {
            enabled: true,
            replies: true,
            ..Default::default()
        },
    )
    .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: p.dir.clone(),
            name: "feat/demo".into(),
            ..Default::default()
        })
        .unwrap();
    b.set_feature_pr_number(f.id, Some(34)).unwrap();
    b.set_feature_state(f.id, FeatureState::InReview, Some("abc"))
        .unwrap();
    let fix = |title: &str| {
        b.create_epic(&NewEpic {
            project_id: Some(p.id),
            base_branch: Some("feat/demo".into()),
            review_fix: true,
            ..NewEpic::new(title, "PR の指摘を直す（架空）")
        })
        .unwrap()
        .id
    };
    let (mine, other) = (fix("直す A"), fix("直す B"));
    let add = |epic: Option<i64>, body: &str| {
        b.add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            epic_id: epic,
            kind: Some(DraftKind::Comment),
            body: body.into(),
            author: "x".into(),
            ..Default::default()
        })
        .unwrap()
        .id
    };
    let w = server(Board::open(&path).unwrap(), Role::Worker { epic_id: mine });
    // 書き直す: 新しいまとめを置くと、古いまとめも残る
    let old = add(Some(mine), "まとめ（古い・架空）");
    let (err, text) = call(
        &w,
        "pr_comment_draft",
        json!({"body": "まとめ（新しい・架空）"}),
    );
    assert!(!err, "{text}");
    let new = b.list_pr_drafts(f.id).unwrap().last().unwrap().id;
    let theirs = add(Some(other), "ほかの Epic のまとめ（架空）");
    let by_main = add(None, "Main・人間の下書き（架空）");
    let sent = add(Some(mine), "送ったまとめ（架空）");
    b.set_pr_draft_state(sent, DraftState::Sent, Some("https://example.invalid/c/1"))
        .unwrap();
    // 自分の古い下書きは取り下げられる
    let (err, text) = call(
        &w,
        "pr_draft_withdraw",
        json!({"draft": old, "reason": "まとめを書き直した"}),
    );
    assert!(!err && text.contains("残り"), "{text}");
    assert_eq!(b.get_pr_draft(old).unwrap().state, DraftState::Dropped);
    assert_eq!(b.get_pr_draft(new).unwrap().state, DraftState::Draft);
    // ほかの Epic・Main（人間）の下書き・送ったものは断る
    for (id, word) in [
        (theirs, "この Epic が置いたものではない"),
        (by_main, "この Epic が置いたものではない"),
        (sent, "送信済み"),
    ] {
        let (err, text) = call(&w, "pr_draft_withdraw", json!({"draft": id, "reason": "x"}));
        assert!(err && text.contains(word), "{text}");
    }
    assert_eq!(b.get_pr_draft(theirs).unwrap().state, DraftState::Draft);
    assert_eq!(b.get_pr_draft(by_main).unwrap().state, DraftState::Draft);
    assert_eq!(b.get_pr_draft(sent).unwrap().state, DraftState::Sent);
    // 返信の下書きを入れていない Project では使えない
    b.set_project_github(
        p.id,
        &GithubSettings {
            enabled: true,
            ..Default::default()
        },
    )
    .unwrap();
    let (err, text) = call(
        &w,
        "pr_draft_withdraw",
        json!({"draft": new, "reason": "x"}),
    );
    assert!(err && text.contains("入れていません"), "{text}");
}

/// 確認待ちの Epic への epic_instruct（docs/ccc2-runtime-missed.md 6 章）: Epic Agent が動いていれば今までどおり
/// 実行中に戻す。実行基盤ごと止まって Epic Agent がいない（名前を外した）なら待機に戻し、ccc2 が起こし直す。
/// どちらも指示は送信待ちに入り、起こし直した後に届く
#[test]
fn instructing_a_reported_epic_whose_agent_stopped_with_the_runtime_resumes_it() {
    let s = with_projects();
    let (err, _) = call(
        &s,
        "epic_create",
        json!({"project":"web","title":"x","goal":"g","criteria":["c"]}),
    );
    assert!(!err);
    let id = s.board.list_epics().unwrap()[0].id;
    let agent = s.board.get_epic(id).unwrap().agent_name();

    // Epic Agent が動いている確認待ち → 実行中
    s.board.set_epic_agent(id, Some(&agent)).unwrap();
    s.board.set_epic_state(id, EpicState::Reported).unwrap();
    let (err, text) = call(&s, "epic_instruct", json!({"epic_id": id, "text":"続けて"}));
    assert!(!err, "{text}");
    assert_eq!(s.board.get_epic(id).unwrap().state, EpicState::Running);

    // 実行基盤ごと止まって Epic Agent の名前を外した確認待ち → 待機（ccc2 が起こし直す）
    s.board.set_epic_agent(id, None).unwrap();
    s.board.set_epic_state(id, EpicState::Reported).unwrap();
    let before = s.board.pending_outbox().unwrap().len();
    let (err, text) = call(
        &s,
        "epic_instruct",
        json!({"epic_id": id, "text":"もう一つ"}),
    );
    assert!(!err, "{text}");
    assert!(text.contains("起こし直してから届けます"), "{text}");
    let e = s.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Pending);
    assert!(s.board.ready_epics().unwrap().iter().any(|x| x.id == id));
    let out = s.board.pending_outbox().unwrap();
    assert_eq!(out.len(), before + 1);
    let last = out.last().unwrap();
    assert_eq!(last.target, agent);
    assert!(last.text.contains("もう一つ"), "{}", last.text);
}

/// Epic の題名になる引数の説明に、個人情報・顧客の名前・データの中身を入れない決まりがある（題名は Slack の通知に出る）
#[test]
fn title_args_carry_the_privacy_rule() {
    let has_rule = |tools: &[Value], name: &str| {
        let t = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} が無い"));
        let d = t["inputSchema"]["properties"]["title"]["description"]
            .as_str()
            .unwrap();
        assert!(
            d.contains("個人情報") && d.contains("顧客の名前") && d.contains("データの中身"),
            "{name}: {d}"
        );
    };
    let main = crate::tools::list(&Role::Main);
    for n in ["epic_create", "epic_update"] {
        has_rule(&main, n);
    }
    let worker = crate::tools::list(&Role::Worker { epic_id: 1 });
    for n in ["epic_define", "change_checkpoint"] {
        has_rule(&worker, n);
    }
    let peers = crate::peers::list();
    for n in ["link_handoff", "link_take", "link_accept"] {
        has_rule(&peers, n);
    }
    // Task の題名は Slack に出ないので、決まりは添えない
    let t = worker.iter().find(|t| t["name"] == "task_add").unwrap();
    assert_eq!(
        t["inputSchema"]["properties"]["title"]["description"],
        "短いタイトル"
    );
}
