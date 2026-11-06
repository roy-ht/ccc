use super::*;

fn epic(title: &str) -> NewEpic {
    NewEpic {
        cwd: "/tmp".into(),
        ..NewEpic::new(title, "goal")
    }
}

#[test]
fn create_and_list_epics() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_epic(&epic("調査")).unwrap();
    assert_eq!(t.state, EpicState::Pending);
    assert_eq!(b.list_epics().unwrap().len(), 1);
    // 作成の記録が残る
    assert_eq!(b.messages_for_epic(t.id).unwrap().len(), 1);
    assert!(b.create_epic(&epic("  ")).is_err());
}

#[test]
fn ready_tasks_respect_dependencies() {
    let b = Board::open_in_memory().unwrap();
    let a = b.create_epic(&epic("a")).unwrap();
    let mut n = epic("b");
    n.depends_on = vec![a.id];
    let c = b.create_epic(&n).unwrap();
    let ready: Vec<i64> = b.ready_epics().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ready, vec![a.id]);
    b.set_epic_state(a.id, EpicState::Done).unwrap();
    let ready: Vec<i64> = b.ready_epics().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ready, vec![c.id]);
    assert!(b.get_epic(a.id).unwrap().finished_at.is_some());
    let mut bad = epic("x");
    bad.depends_on = vec![999];
    assert!(b.create_epic(&bad).is_err());
}

#[test]
fn main_notifications_are_marked_once() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_epic(&epic("a")).unwrap();
    let m = b
        .add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Report,
            author: "epic-1".into(),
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
    let id = b.enqueue("epic-1", "hello").unwrap();
    b.enqueue("main", "hi").unwrap();
    b.outbox_failed(id, "unavailable").unwrap();
    let p = b.pending_outbox().unwrap();
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].attempts, 1);
    b.outbox_drop_target("epic-1").unwrap();
    let p = b.pending_outbox().unwrap();
    assert_eq!(p.len(), 1);
    b.outbox_sent(p[0].id).unwrap();
    assert!(b.pending_outbox().unwrap().is_empty());
}

#[test]
fn questions_and_answers_follow_reference() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_epic(&epic("a")).unwrap();
    let q = b
        .add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Question,
            author: "human".into(),
            body: "なぜ?".into(),
            reference: Some(format!("epic:{}", t.id)),
            notify_main: true,
        })
        .unwrap();
    b.add_message(&NewMessage {
        epic_id: Some(t.id),
        kind: MessageKind::Answer,
        author: "main".into(),
        body: "理由".into(),
        reference: Some(format!("msg:{}", q.id)),
        notify_main: false,
    })
    .unwrap();
    let thread = b.messages_for_reference(&format!("epic:{}", t.id)).unwrap();
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1].kind, MessageKind::Answer);
}

#[test]
fn bundles_require_same_repo() {
    let b = Board::open_in_memory().unwrap();
    let mk = |repo: &str, id: &str| NewChange {
        epic_id: None,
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
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let a = Board::open(&path).unwrap();
    let b = Board::open(&path).unwrap();
    let v0 = a.data_version().unwrap();
    b.create_epic(&epic("x")).unwrap();
    assert_ne!(a.data_version().unwrap(), v0);
}

#[test]
fn projects_and_focus() {
    let b = Board::open_in_memory().unwrap();
    let np = |name: &str, host: Option<&str>, dir: &str| NewProject {
        name: name.into(),
        host: host.map(str::to_string),
        dir: dir.into(),
        shared: vec![],
        copied: vec![],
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

    let mut t = epic("t");
    t.project_id = Some(web.id);
    let t = b.create_epic(&t).unwrap();
    assert_eq!(t.project_id, Some(web.id));

    b.set_main_focus(web.id).unwrap();
    assert_eq!(b.main_focus().unwrap().unwrap().0.id, web.id);

    // 終わっていない Epic があると消せない。終われば消せて、Epic は Project なしになる
    assert!(b.delete_project(web.id).is_err());
    b.set_epic_state(t.id, EpicState::Done).unwrap();
    b.delete_project(web.id).unwrap();
    assert_eq!(b.get_epic(t.id).unwrap().project_id, None);
    assert!(b.main_focus().unwrap().is_none());

    let renamed = b
        .update_project(infra.id, &np("infra2", Some("dev"), "~/infra"))
        .unwrap();
    assert_eq!(renamed.name, "infra2");
}

#[test]
fn old_task_based_database_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT);")
            .unwrap();
        c.pragma_update(None, "user_version", 3).unwrap();
    }
    // 版 3 までの DB は退避して、新しく作る
    let b = Board::open(&path).unwrap();
    assert!(b.list_epics().unwrap().is_empty());
    assert!(dir.path().join("board.v3.bak.db").exists());
    drop(b);
    // 新しい版の DB はそのまま開く
    let b = Board::open(&path).unwrap();
    b.create_epic(&NewEpic::new("e", "g")).unwrap();
    drop(b);
    assert_eq!(Board::open(&path).unwrap().list_epics().unwrap().len(), 1);
}

#[test]
fn project_shared_and_copied_are_kept_and_checked() {
    let b = Board::open_in_memory().unwrap();
    let np = |shared: Vec<&str>, copied: Vec<&str>| NewProject {
        name: "p".into(),
        host: None,
        dir: "/src/p".into(),
        shared: shared.into_iter().map(String::from).collect(),
        copied: copied.into_iter().map(String::from).collect(),
    };
    let p = b
        .create_project(&np(vec!["data", " ../out ", ""], vec![".env"]))
        .unwrap();
    // 空白を除き、空のものは捨てる
    assert_eq!(p.shared, vec!["data", "../out"]);
    assert_eq!(p.copied, vec![".env"]);
    let p = b.update_project(p.id, &np(vec![], vec!["a/b"])).unwrap();
    assert!(p.shared.is_empty());
    assert_eq!(b.get_project(p.id).unwrap().copied, vec!["a/b"]);
    // 絶対パス・ディレクトリそのもの・.git は使えない
    for bad in ["/abs", "~/x", "..", "./", "a/.git/x"] {
        assert!(
            b.update_project(p.id, &np(vec![bad], vec![])).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn tasks_inside_an_epic() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    let other = b.create_epic(&epic("別")).unwrap();
    let t1 = b.add_task(e.id, "調べる", "", "epic-1").unwrap();
    let t2 = b.add_task(e.id, "直す", "詳細", "epic-1").unwrap();
    let o1 = b.add_task(other.id, "x", "", "main").unwrap();
    // 番号は Epic ごとの連番
    assert_eq!((t1.seq, t2.seq, o1.seq), (1, 2, 1));
    assert_eq!(t2.label(), format!("#{}.2", e.id));
    assert_eq!(t1.state, TaskState::Todo);
    let t1 = b
        .update_task(
            e.id,
            1,
            &TaskUpdate {
                state: Some(TaskState::Done),
                handoff: Some("API は v2 を使う".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(t1.state.is_closed());
    assert_eq!(t1.title, "調べる", "指定しない項目は変えない");
    assert_eq!(b.list_tasks(e.id).unwrap().len(), 2);
    assert_eq!(b.all_tasks().unwrap().len(), 3);
    assert!(b.add_task(999, "x", "", "m").is_err());
    assert!(b.update_task(e.id, 9, &TaskUpdate::default()).is_err());
    assert_eq!(Board::parse_task_ref("#11.3"), Some((11, 3)));
    assert_eq!(Board::parse_task_ref("11"), None);

    b.set_epic_handoff(e.id, "次は直すの続き").unwrap();
    b.set_epic_session(e.id, "sess-1").unwrap();
    let e = b.get_epic(e.id).unwrap();
    assert_eq!(e.handoff, "次は直すの続き");
    assert_eq!(e.session_id.as_deref(), Some("sess-1"));
}
