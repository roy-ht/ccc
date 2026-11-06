use super::*;

fn task(title: &str) -> NewTask {
    NewTask {
        title: title.into(),
        goal: "goal".into(),
        machine: None,
        cwd: "/tmp".into(),
        worktree: false,
        base: None,
        depends_on: vec![],
        permission_mode: None,
        created_by: "main".into(),
        project_id: None,
    }
}

#[test]
fn create_and_list_tasks() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_task(&task("調査")).unwrap();
    assert_eq!(t.state, TaskState::Pending);
    assert_eq!(b.list_tasks().unwrap().len(), 1);
    // 作成の記録が残る
    assert_eq!(b.messages_for_task(t.id).unwrap().len(), 1);
    assert!(b.create_task(&task("  ")).is_err());
}

#[test]
fn ready_tasks_respect_dependencies() {
    let b = Board::open_in_memory().unwrap();
    let a = b.create_task(&task("a")).unwrap();
    let mut n = task("b");
    n.depends_on = vec![a.id];
    let c = b.create_task(&n).unwrap();
    let ready: Vec<i64> = b.ready_tasks().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ready, vec![a.id]);
    b.set_task_state(a.id, TaskState::Done).unwrap();
    let ready: Vec<i64> = b.ready_tasks().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ready, vec![c.id]);
    assert!(b.get_task(a.id).unwrap().finished_at.is_some());
    let mut bad = task("x");
    bad.depends_on = vec![999];
    assert!(b.create_task(&bad).is_err());
}

#[test]
fn main_notifications_are_marked_once() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_task(&task("a")).unwrap();
    let m = b
        .add_message(&NewMessage {
            task_id: Some(t.id),
            kind: MessageKind::Report,
            author: "task-1".into(),
            body: "done".into(),
            reference: None,
            notify_main: true,
        })
        .unwrap();
    assert_eq!(b.pending_main_notifications().unwrap().len(), 1);
    b.mark_main_notified(&[m.id]).unwrap();
    assert!(b.pending_main_notifications().unwrap().is_empty());
}

#[test]
fn outbox_retries_and_drops() {
    let b = Board::open_in_memory().unwrap();
    let id = b.enqueue("task-1", "hello").unwrap();
    b.enqueue("main", "hi").unwrap();
    b.outbox_failed(id, "unavailable").unwrap();
    let p = b.pending_outbox().unwrap();
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].attempts, 1);
    b.outbox_drop_target("task-1").unwrap();
    let p = b.pending_outbox().unwrap();
    assert_eq!(p.len(), 1);
    b.outbox_sent(p[0].id).unwrap();
    assert!(b.pending_outbox().unwrap().is_empty());
}

#[test]
fn questions_and_answers_follow_reference() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_task(&task("a")).unwrap();
    let q = b
        .add_message(&NewMessage {
            task_id: Some(t.id),
            kind: MessageKind::Question,
            author: "human".into(),
            body: "なぜ?".into(),
            reference: Some(format!("task:{}", t.id)),
            notify_main: true,
        })
        .unwrap();
    b.add_message(&NewMessage {
        task_id: Some(t.id),
        kind: MessageKind::Answer,
        author: "main".into(),
        body: "理由".into(),
        reference: Some(format!("msg:{}", q.id)),
        notify_main: false,
    })
    .unwrap();
    let thread = b.messages_for_reference(&format!("task:{}", t.id)).unwrap();
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1].kind, MessageKind::Answer);
}

#[test]
fn bundles_require_same_repo() {
    let b = Board::open_in_memory().unwrap();
    let mk = |repo: &str, id: &str| NewChange {
        task_id: None,
        repo: repo.into(),
        branch: "b".into(),
        base_rev: "a".into(),
        head_rev: "c".into(),
        change_id: id.into(),
        title: id.into(),
    };
    let c1 = b.add_change(&mk("/r1", "x1")).unwrap();
    let c2 = b.add_change(&mk("/r2", "x2")).unwrap();
    let ok = b.propose_bundle(&NewBundle {
        repo: "/r1".into(),
        title: "t".into(),
        note: String::new(),
        change_ids: vec![c1.id],
        auto: false,
        created_by: "main".into(),
    });
    assert!(ok.is_ok());
    let bad = b.propose_bundle(&NewBundle {
        repo: "/r1".into(),
        title: "t".into(),
        note: String::new(),
        change_ids: vec![c1.id, c2.id],
        auto: false,
        created_by: "main".into(),
    });
    assert!(bad.is_err());
    // 同じ change_id の追加は更新になる
    let again = b
        .add_change(&NewChange {
            head_rev: "d".into(),
            ..mk("/r1", "x1")
        })
        .unwrap();
    assert_eq!(again.id, c1.id);
    assert_eq!(again.head_rev, "d");
}

#[test]
fn data_version_changes_on_other_connection_write() {
    let dir = std::env::temp_dir().join(format!("ccc2-board-test-{}", now_ms()));
    let path = dir.join("board.db");
    let a = Board::open(&path).unwrap();
    let b = Board::open(&path).unwrap();
    let v0 = a.data_version().unwrap();
    b.create_task(&task("x")).unwrap();
    assert_ne!(a.data_version().unwrap(), v0);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn projects_and_focus() {
    let b = Board::open_in_memory().unwrap();
    let np = |name: &str, host: Option<&str>, dir: &str| NewProject {
        name: name.into(),
        host: host.map(str::to_string),
        dir: dir.into(),
    };
    let web = b.create_project(&np("web", None, "/src/web")).unwrap();
    let infra = b
        .create_project(&np("infra", Some("dev"), "~/infra"))
        .unwrap();
    assert!(infra.is_remote());
    assert_eq!(infra.location(), "dev:~/infra");
    assert_ne!(web.color, infra.color);
    // 名前の重複（大文字・小文字は区別しない）・空白・相対パスは不可
    assert!(b.create_project(&np("WEB", None, "/x")).is_err());
    assert!(b.create_project(&np("a b", None, "/x")).is_err());
    assert!(b.create_project(&np("x", None, "rel")).is_err());
    assert!(b.create_project(&np("y", None, "~/x")).is_err());
    assert_eq!(b.find_project("Web").unwrap().id, web.id);

    let mut t = task("t");
    t.project_id = Some(web.id);
    let t = b.create_task(&t).unwrap();
    assert_eq!(t.project_id, Some(web.id));

    b.set_main_focus(web.id).unwrap();
    assert_eq!(b.main_focus().unwrap().unwrap().0.id, web.id);

    // 終わっていないタスクがあると消せない。終われば消せて、タスクは Project なしになる
    assert!(b.delete_project(web.id).is_err());
    b.set_task_state(t.id, TaskState::Done).unwrap();
    b.delete_project(web.id).unwrap();
    assert_eq!(b.get_task(t.id).unwrap().project_id, None);
    assert!(b.main_focus().unwrap().is_none());

    let renamed = b
        .update_project(infra.id, &np("infra2", Some("dev"), "~/infra"))
        .unwrap();
    assert_eq!(renamed.name, "infra2");
}

#[test]
fn migrates_v1_database() {
    let dir = std::env::temp_dir().join(format!("ccc2-board-mig-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("board.db");
    let _ = std::fs::remove_file(&path);
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(schema::V1_FOR_TEST).unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
        c.execute(
            "INSERT INTO tasks (title, state, created_by, created_at, updated_at) VALUES ('old', 'done', 'main', 0, 0)",
            [],
        )
        .unwrap();
    }
    let b = Board::open(&path).unwrap();
    let ts = b.list_tasks().unwrap();
    assert_eq!(ts.len(), 1);
    assert_eq!(ts[0].project_id, None);
    b.create_project(&NewProject {
        name: "p".into(),
        host: None,
        dir: "/p".into(),
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
