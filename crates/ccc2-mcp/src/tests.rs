use super::*;
use crate::Peers;
use ccc2_board::{Board, MessageKind, NewProject, NewTask, TaskState, now_ms};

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

#[test]
fn initialize_and_list_tools() {
    let s = Server {
        board: Board::open_in_memory().unwrap(),
        role: Role::Main,
        peers: None,
    };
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
    assert!(names.contains(&"task_create".to_string()));
    assert!(!names.contains(&"report_done".to_string()));
}

#[test]
fn main_creates_worker_reports_main_is_notified() {
    let path = std::env::temp_dir().join(format!("ccc2-mcp-test-{}.db", now_ms()));
    let main = Server {
        board: Board::open(&path).unwrap(),
        role: Role::Main,
        peers: None,
    };
    main.board
        .create_project(&NewProject {
            name: "tmp".into(),
            host: None,
            dir: "/tmp".into(),
        })
        .unwrap();
    let (err, text) = call(
        &main,
        "task_create",
        json!({"project":"tmp","title":"調査","goal":"g"}),
    );
    assert!(!err, "{text}");
    let id = main.board.list_tasks().unwrap()[0].id;
    let worker = Server {
        board: Board::open(&path).unwrap(),
        role: Role::Worker { task_id: id },
        peers: None,
    };
    let (err, _) = call(
        &worker,
        "task_create",
        json!({"title":"x","goal":"g","cwd":"/tmp"}),
    );
    assert!(err, "worker can't create tasks");
    let (err, _) = call(&worker, "report_done", json!({"summary":"できた"}));
    assert!(!err);
    let t = main.board.get_task(id).unwrap();
    assert_eq!(t.state, TaskState::Done);
    let pending = main.board.pending_main_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, MessageKind::Report);
    std::fs::remove_file(path).ok();
}

#[test]
fn ask_and_answer_round_trip() {
    let board = Board::open_in_memory().unwrap();
    let t = board
        .create_task(&NewTask {
            title: "t".into(),
            goal: "g".into(),
            machine: None,
            cwd: "/tmp".into(),
            worktree: false,
            base: None,
            depends_on: vec![],
            permission_mode: None,
            created_by: "main".into(),
            project_id: None,
        })
        .unwrap();
    board.set_task_state(t.id, TaskState::Running).unwrap();
    let w = Server {
        board,
        role: Role::Worker { task_id: t.id },
        peers: None,
    };
    let (_, text) = call(&w, "ask", json!({"question":"A と B どちら?"}));
    assert!(text.contains("相談 #"));
    assert_eq!(
        w.board.get_task(t.id).unwrap().state,
        TaskState::NeedsDecision
    );
    let q = w.board.pending_main_notifications().unwrap()[0].id;
    let m = Server {
        board: w.board,
        role: Role::Main,
        peers: None,
    };
    let (err, _) = call(&m, "answer", json!({"message_id": q, "text": "A"}));
    assert!(!err);
    assert_eq!(m.board.get_task(t.id).unwrap().state, TaskState::Running);
    let out = m.board.pending_outbox().unwrap();
    assert_eq!(out[0].target, format!("task-{}", t.id));
    assert!(out[0].text.contains("A"));
}

fn with_projects() -> Server {
    let board = Board::open_in_memory().unwrap();
    board
        .create_project(&NewProject {
            name: "web".into(),
            host: None,
            dir: "/src/web".into(),
        })
        .unwrap();
    board
        .create_project(&NewProject {
            name: "infra".into(),
            host: Some("dev".into()),
            dir: "~/infra".into(),
        })
        .unwrap();
    Server {
        board,
        role: Role::Main,
        peers: None,
    }
}

#[test]
fn task_create_needs_a_project_and_stays_inside_it() {
    let s = with_projects();
    // Project の指定は必須・存在しないものは一覧つきで断る
    let (err, _) = call(&s, "task_create", json!({"title":"x","goal":"g"}));
    assert!(err);
    let (err, text) = call(
        &s,
        "task_create",
        json!({"project":"nope","title":"x","goal":"g"}),
    );
    assert!(err && text.contains("web"), "{text}");
    // 外のディレクトリと .. は不可
    for cwd in ["/etc", "/src/webx", "../x"] {
        let (err, text) = call(
            &s,
            "task_create",
            json!({"project":"web","title":"x","goal":"g","cwd":cwd}),
        );
        assert!(err, "{cwd}: {text}");
    }
    // 相対パスは Project のディレクトリから
    let (err, text) = call(
        &s,
        "task_create",
        json!({"project":"WEB","title":"x","goal":"g","cwd":"pkg/a"}),
    );
    assert!(!err, "{text}");
    let t = &s.board.list_tasks().unwrap()[0];
    assert_eq!(t.cwd, "/src/web/pkg/a");
    assert_eq!(t.machine, None);
    // 作ったら、その Project が Main session の対象になる
    assert_eq!(s.board.main_focus().unwrap().unwrap().0.name, "web");

    // リモートの Project では接続先が入り、待機のままになると伝える
    let (err, text) = call(
        &s,
        "task_create",
        json!({"project":"infra","title":"y","goal":"g"}),
    );
    assert!(!err && text.contains("待機"), "{text}");
    let t = &s.board.list_tasks().unwrap()[0];
    assert_eq!(t.machine.as_deref(), Some("dev"));
    assert_eq!(t.cwd, "~/infra");
}

#[test]
fn focus_and_list_projects() {
    let s = with_projects();
    let (err, text) = call(&s, "project_focus", json!({"project":"infra"}));
    assert!(!err, "{text}");
    let (_, text) = call(&s, "project_list", json!({}));
    assert!(text.contains("infra（今の対象）"), "{text}");
    let (err, _) = call(&s, "project_focus", json!({"project":"zzz"}));
    assert!(err);
}

#[test]
fn relative_cwd_is_rejected() {
    let s = Server {
        board: Board::open_in_memory().unwrap(),
        role: Role::Main,
        peers: None,
    };
    let (err, text) = call(
        &s,
        "task_create",
        json!({"project":"x","title":"x","goal":"g","cwd":"rel"}),
    );
    assert!(err, "{text}");
}

/// 一時的な ~/.ccc2 に、レベルの違うアカウントを 3 つ用意する（b1, b2: B / a1: A）。
fn peer_root() -> std::path::PathBuf {
    // 並列に走るテストで重ならないように連番を付ける
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "ccc2-peers-{}-{}-{n}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&root).unwrap();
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
        })
        .unwrap();
    }
    root
}

fn main_of(root: &std::path::Path, id: &str) -> Server {
    Server {
        board: Board::open(&root.join("accounts").join(id).join("board.db")).unwrap(),
        role: Role::Main,
        peers: Some(Peers {
            me: id.into(),
            root: root.to_path_buf(),
        }),
    }
}

#[test]
fn handoff_up_returns_only_state() {
    let root = peer_root();
    let b = main_of(&root, "b1");
    let a = main_of(&root, "a1");
    let (err, text) = call(
        &b,
        "task_create",
        json!({"project":"p","title":"元","goal":"g"}),
    );
    assert!(!err, "{text}");
    let btask = b.board.list_tasks().unwrap()[0].id;

    // B は A を読めない・A へは引き継げる
    let (err, _) = call(&b, "peer_overview", json!({"account":"a1"}));
    assert!(err);
    let (_, text) = call(&b, "accounts_list", json!({}));
    assert!(text.contains("上のレベル: 引き継げる"), "{text}");
    let (err, text) = call(
        &b,
        "link_handoff",
        json!({"account":"a1","task_id":btask,"title":"秘密の作業","goal":"これをして"}),
    );
    assert!(!err, "{text}");

    // A は依頼を読み、受ける
    let (_, text) = call(&a, "link_list", json!({}));
    assert!(
        text.contains("これをして") && text.contains("受付待ち"),
        "{text}"
    );
    let (err, text) = call(&a, "link_accept", json!({"link_id":1,"project":"p"}));
    assert!(!err, "{text}");
    let at = a.board.list_tasks().unwrap()[0].clone();
    assert!(at.goal.contains("これをして") && at.goal.contains("link #1"));
    // A のタスクの成果は B には見えない
    a.board
        .set_task_result(at.id, "A の機密の成果", None)
        .unwrap();
    let (_, text) = call(&b, "link_list", json!({}));
    assert!(
        text.contains("秘密の作業") && !text.contains("機密の成果"),
        "{text}"
    );
    // 2 回は受けられない・受けた後は取り下げられない
    let (err, _) = call(&a, "link_accept", json!({"link_id":1,"project":"p"}));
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
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn take_from_lower_and_same_level() {
    let root = peer_root();
    let b = main_of(&root, "b1");
    let b2 = main_of(&root, "b2");
    let a = main_of(&root, "a1");
    call(
        &b,
        "task_create",
        json!({"project":"p","title":"B の仕事","goal":"B の本文"}),
    );
    let btask = b.board.list_tasks().unwrap()[0].id;

    // A は B を読める
    let (err, text) = call(&a, "peer_task", json!({"account":"b1","task_id":btask}));
    assert!(!err && text.contains("B の本文"), "{text}");
    // A が請け負う。A の書いた目的は B に見えない
    let (err, text) = call(
        &a,
        "link_take",
        json!({"account":"b1","task_id":btask,"project":"p","title":"A 側","goal":"A だけの指示"}),
    );
    assert!(!err, "{text}");
    let (_, text) = call(&b, "link_list", json!({}));
    assert!(
        text.contains("請け負い") && !text.contains("A だけの指示"),
        "{text}"
    );
    // B は A のタスクを請け負えない（読めないため）
    let (err, _) = call(
        &b,
        "link_take",
        json!({"account":"a1","task_id":1,"project":"p","title":"x","goal":"y"}),
    );
    assert!(err);
    // 同じレベル同士は読める・請け負える
    let (err, _) = call(&b2, "peer_overview", json!({"account":"b1"}));
    assert!(!err);
    let (err, text) = call(
        &b2,
        "link_take",
        json!({"account":"b1","task_id":btask,"project":"p","title":"b2 側","goal":"g"}),
    );
    assert!(!err, "{text}");
    std::fs::remove_dir_all(root).ok();
}
