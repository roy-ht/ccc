use super::*;

fn epic(title: &str) -> NewEpic {
    NewEpic {
        cwd: "/tmp".into(),
        ..NewEpic::new(title, "goal")
    }
}

#[test]
fn epic_workspace_flag_is_stored_and_toggled() {
    let b = Board::open_in_memory().unwrap();
    // 既定は使わない
    let plain = b.create_epic(&epic("ふつう")).unwrap();
    assert!(!plain.workspace);
    let ws = b
        .create_epic(&NewEpic {
            workspace: true,
            ..epic("workspace を使う")
        })
        .unwrap();
    assert!(b.get_epic(ws.id).unwrap().workspace);
    b.set_epic_workspace(plain.id, true).unwrap();
    assert!(b.get_epic(plain.id).unwrap().workspace);
    b.set_epic_workspace(ws.id, false).unwrap();
    assert!(!b.get_epic(ws.id).unwrap().workspace);
    assert!(b.set_epic_workspace(9999, true).is_err());
    // JSON に無ければ使わない
    let n: NewEpic = serde_json::from_str(r#"{"title":"t"}"#).unwrap();
    assert!(!n.workspace);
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

/// 人間の入力の印・「今すぐ渡す」・送る直前の押さえと取り消しの競合（docs/ccc2-correct-input.md）
#[test]
fn human_outbox_claim_and_cancel_race() {
    let b = Board::open_in_memory().unwrap();
    let h = b.enqueue_human("main", "やって").unwrap();
    let c = b.enqueue("main", "[ccc] 知らせ").unwrap();
    let p = b.pending_outbox().unwrap();
    assert!(p[0].human && !p[0].urgent);
    assert!(!p[1].human);
    assert!(b.outbox_urgent(h).unwrap());
    assert!(b.pending_outbox().unwrap()[0].urgent);
    // 送る側が先に押さえたら、取り消しは失敗する（安全な側: 訂正として送り直す）
    assert!(b.outbox_claim(h).unwrap());
    assert!(b.outbox_cancel(h).unwrap().is_none());
    assert!(!b.outbox_urgent(h).unwrap());
    assert!(b.outbox_delivered(h).unwrap());
    // 送れなかったら戻す。戻した後は取り消せる
    b.outbox_unclaim(h).unwrap();
    assert!(b.outbox_cancel(h).unwrap().is_some());
    // 取り消した後は押さえられない（送らない）
    assert!(!b.outbox_claim(h).unwrap());
    assert!(b.outbox_claim(c).unwrap());
    assert!(!b.outbox_claim(c).unwrap(), "2 度は押さえない");
    assert!(b.pending_outbox().unwrap().is_empty());
}

/// 人間が止めた宛先は覚えておき、送っていない指示は 1 件ずつ取り消せる
#[test]
fn held_agents_and_cancelled_outbox() {
    let b = Board::open_in_memory().unwrap();
    assert!(b.held_agents().unwrap().is_empty());
    b.hold_agent("epic-1").unwrap();
    let at = b.held_agents().unwrap()["epic-1"];
    b.hold_agent("epic-1").unwrap(); // 2 度目は時刻を変えない
    assert_eq!(b.held_agents().unwrap()["epic-1"], at);
    b.hold_agent("main").unwrap();
    assert_eq!(b.held_agents().unwrap().len(), 2);
    assert!(b.release_agent("epic-1").unwrap());
    assert!(!b.release_agent("epic-1").unwrap());
    assert_eq!(
        b.held_agents().unwrap().keys().collect::<Vec<_>>(),
        ["main"]
    );

    let a = b.enqueue("epic-1", "やっぱり別の方法で").unwrap();
    let c = b.enqueue("epic-1", "続けて").unwrap();
    let got = b.outbox_cancel(a).unwrap().unwrap();
    assert_eq!(got.text, "やっぱり別の方法で");
    assert!(b.outbox_cancel(a).unwrap().is_none(), "2 度は取り消せない");
    assert!(!b.outbox_delivered(c).unwrap(), "まだ送っていない");
    b.outbox_sent(c).unwrap();
    assert!(b.outbox_delivered(c).unwrap());
    assert!(
        !b.outbox_delivered(a).unwrap(),
        "取り消したものは届いていない"
    );
    assert!(
        b.outbox_cancel(c).unwrap().is_none(),
        "送った後は取り消せない"
    );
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

/// 確認・質問で止まった記録（参照 `prompt:<Epic>`）だけを、時刻で絞って読む
#[test]
fn prompt_messages_are_read_by_reference_prefix() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("確認")).unwrap();
    let mk = |reference: Option<String>| NewMessage {
        epic_id: Some(e.id),
        kind: MessageKind::Decision,
        author: "ccc".into(),
        body: "権限の確認で止まっています: x".into(),
        reference,
        notify_main: false,
    };
    let p = b.add_message(&mk(Some(prompt_reference(e.id)))).unwrap();
    b.add_message(&mk(None)).unwrap();
    b.add_message(&mk(Some(format!("epic:{}", e.id)))).unwrap();
    b.add_message(&mk(Some("prompts".into()))).unwrap();
    let got = b.prompt_messages_since(0).unwrap();
    assert_eq!(got.iter().map(|m| m.id).collect::<Vec<_>>(), vec![p.id]);
    assert_eq!(got[0].notify_main, 0);
    assert!(
        b.prompt_messages_since(p.created_at + 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn changes_are_upserted_and_held_ones_wait_for_approval() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("会話欄")).unwrap();
    let mk = |id: &str, held: bool| NewChange {
        epic_id: Some(e.id),
        repo: "/r1".into(),
        branch: "b".into(),
        base_rev: "a".into(),
        head_rev: "c".into(),
        change_id: id.into(),
        title: id.into(),
        base_branch: "main".into(),
        held,
    };
    let c1 = b.add_change(&mk("x1", false)).unwrap();
    assert_eq!(c1.state, ChangeState::Stacked);
    // 同じ change_id の追加は更新になる（解消の後など。衝突の印と待っている理由は消える）
    b.set_change_conflict(c1.id, Some("a.txt")).unwrap();
    b.set_change_blocked(c1.id, Some("未コミットの変更"))
        .unwrap();
    let again = b
        .add_change(&NewChange {
            head_rev: "d".into(),
            ..mk("x1", false)
        })
        .unwrap();
    assert_eq!(again.id, c1.id);
    assert_eq!(again.head_rev, "d");
    assert!(again.conflict.is_none() && again.blocked.is_none());
    // hold の Epic の成果はマージの確認待ち。人間か Main session が決めるとマージ待ちになる
    let held = b.add_change(&mk("x2", true)).unwrap();
    assert_eq!(held.state, ChangeState::Held);
    assert!(
        b.approve_change(c1.id, "main").is_err(),
        "確認待ちでないものは断る"
    );
    let ok = b.approve_change(held.id, "human").unwrap();
    assert_eq!(ok.state, ChangeState::Stacked);
    let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_ne!(m.notify_main, 0, "人間が決めたら Main session に知らせる");
    assert_eq!(m.kind, MessageKind::Judgment);
}

#[test]
fn dropping_a_change_needs_a_reason_and_leaves_a_record() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("会話欄")).unwrap();
    let mk = |id: &str| NewChange {
        epic_id: Some(e.id),
        repo: "/r".into(),
        branch: format!("br-{id}"),
        base_rev: "a".into(),
        head_rev: "c".into(),
        change_id: id.into(),
        title: id.into(),
        base_branch: "main".into(),
        held: false,
    };
    let c1 = b.add_change(&mk("x1")).unwrap();
    let c3 = b.add_change(&mk("x3")).unwrap();
    b.set_change_conflict(c1.id, Some("a.txt")).unwrap();

    // 理由は必須
    assert!(b.drop_change(c1.id, "  ", "main").is_err());
    let d = b.drop_change(c1.id, "#5 で取り込み済み", "main").unwrap();
    assert_eq!(d.state, ChangeState::Dropped);
    assert!(d.conflict.is_none(), "取り下げたら衝突の印は消す");
    assert_eq!(d.branch, "br-x1", "ブランチは残す");
    // 記録が Epic のやり取りに残る（Main session が取り下げたので Main には知らせない）
    let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert!(m.body.contains("#5 で取り込み済み"), "{}", m.body);
    assert!(m.body.contains("Change #1"), "{}", m.body);
    assert_eq!(m.reference.as_deref(), Some("change:1"));
    assert_eq!(m.notify_main, 0);
    // 二度は取り下げられない・マージ済みは取り下げられない
    assert!(b.drop_change(c1.id, "again", "main").is_err());
    let merged = b.add_change(&mk("x4")).unwrap();
    b.set_change_state(merged.id, ChangeState::Merged, None)
        .unwrap();
    assert!(b.drop_change(merged.id, "r", "main").is_err());
    // 人間が取り下げたときは Main session に知らせる
    b.drop_change(c3.id, "要らなくなった", "human").unwrap();
    let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_ne!(m.notify_main, 0);
    assert_eq!(m.kind, MessageKind::Judgment);
}

#[test]
fn a_change_being_resolved_cannot_be_dropped() {
    let b = Board::open_in_memory().unwrap();
    let c = b
        .add_change(&NewChange {
            epic_id: None,
            repo: "/r".into(),
            branch: "b".into(),
            base_rev: "a".into(),
            head_rev: "c".into(),
            change_id: "x".into(),
            title: "x".into(),
            base_branch: "main".into(),
            held: false,
        })
        .unwrap();
    let r = b
        .create_epic(&NewEpic {
            base: Some(format!("resolve:{}", c.id)),
            ..epic("解消")
        })
        .unwrap();
    assert!(b.drop_change(c.id, "r", "main").is_err());
    b.set_epic_state(r.id, EpicState::Cancelled).unwrap();
    assert!(b.drop_change(c.id, "r", "main").is_ok());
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
        cleanup: vec![],
        instructions: String::new(),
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
fn old_version_database_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT);")
            .unwrap();
        c.pragma_update(None, "user_version", 4).unwrap();
    }
    // 古い版の DB は退避して、新しく作る
    let b = Board::open(&path).unwrap();
    assert!(b.list_epics().unwrap().is_empty());
    assert!(dir.path().join("board.v4.bak.db").exists());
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
        cleanup: vec![],
        instructions: String::new(),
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
fn project_cleanup_patterns_add_remove_and_check() {
    let b = Board::open_in_memory().unwrap();
    let p = b
        .create_project(&NewProject {
            name: "p".into(),
            dir: "/src/p".into(),
            ..Default::default()
        })
        .unwrap();
    // 既定は空（何を消してよいかは人間が決める）
    assert!(p.cleanup.is_empty());
    assert!(b.add_project_cleanup(p.id, " target/ ").unwrap());
    assert!(b.add_project_cleanup(p.id, "*.log").unwrap());
    // 同じものは足さない
    assert!(!b.add_project_cleanup(p.id, "target/").unwrap());
    assert_eq!(
        b.get_project(p.id).unwrap().cleanup,
        vec!["target/", "*.log"]
    );
    // すべてに当たるもの・.git・外を指すものは使えない
    for bad in ["*", "/", "../x", ".git/", ""] {
        assert!(b.add_project_cleanup(p.id, bad).is_err(), "{bad}");
    }
    assert!(b.remove_project_cleanup(p.id, "target/").unwrap());
    assert!(!b.remove_project_cleanup(p.id, "target/").unwrap());
    assert_eq!(b.get_project(p.id).unwrap().cleanup, vec!["*.log"]);
    // 画面の保存（update_project）でも同じ確かめをし、空の行は捨てる
    let np = |cleanup: Vec<&str>| NewProject {
        name: "p".into(),
        dir: "/src/p".into(),
        cleanup: cleanup.into_iter().map(String::from).collect(),
        ..Default::default()
    };
    let p = b
        .update_project(p.id, &np(vec!["node_modules/", ""]))
        .unwrap();
    assert_eq!(p.cleanup, vec!["node_modules/"]);
    assert!(b.update_project(p.id, &np(vec!["**"])).is_err());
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
                handoff: Some(Handoff {
                    notes: "API は v2 を使う".into(),
                    ..Default::default()
                }),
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

    let h = Handoff {
        done: "調べた".into(),
        next: "直すの続き".into(),
        ..Default::default()
    };
    b.set_epic_handoff(e.id, &h).unwrap();
    b.set_epic_session(e.id, "sess-1").unwrap();
    let e = b.get_epic(e.id).unwrap();
    assert_eq!(e.handoff, h);
    assert_eq!(
        e.handoff.render(),
        "- 済んだこと: 調べた\n- 次にやること: 直すの続き"
    );
    assert_eq!(e.session_id.as_deref(), Some("sess-1"));
}

#[test]
fn waiting_task_needs_a_reason_and_clears_it_later() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    b.add_task(e.id, "調べる", "", "epic-1").unwrap();
    let wait = |reason: &str| TaskUpdate {
        state: Some(TaskState::Waiting),
        wait_reason: Some(reason.into()),
        ..Default::default()
    };
    assert!(b.update_task(e.id, 1, &wait(" ")).is_err(), "理由が要る");
    let t = b.update_task(e.id, 1, &wait("相談の答え")).unwrap();
    assert_eq!(
        (t.state, t.wait_reason.as_str()),
        (TaskState::Waiting, "相談の答え")
    );
    let t = b
        .update_task(
            e.id,
            1,
            &TaskUpdate {
                state: Some(TaskState::Doing),
                assignee: Some("sub-a".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(t.wait_reason, "", "待ちでなくなったら理由は消す");
    assert_eq!(t.assignee, "sub-a");
}

#[test]
fn ready_epics_follow_priority_then_number() {
    let b = Board::open_in_memory().unwrap();
    let a = b.create_epic(&epic("a")).unwrap();
    let low = b
        .create_epic(&NewEpic {
            priority: Priority::Low,
            ..epic("low")
        })
        .unwrap();
    let high = b
        .create_epic(&NewEpic {
            priority: Priority::High,
            ..epic("high")
        })
        .unwrap();
    let order: Vec<i64> = b.ready_epics().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(order, vec![high.id, a.id, low.id]);
    b.set_epic_priority(low.id, Priority::High).unwrap();
    let order: Vec<i64> = b.ready_epics().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(order, vec![low.id, high.id, a.id]);
}

#[test]
fn criteria_are_reported_and_waived() {
    let b = Board::open_in_memory().unwrap();
    let e = b
        .create_epic(&NewEpic {
            criteria: vec!["テストが通る".into(), " ".into(), "文書を直す".into()],
            ..epic("目標")
        })
        .unwrap();
    let cs = b.list_criteria(e.id).unwrap();
    assert_eq!(cs.len(), 2, "空の条件は捨てる");
    assert_eq!((cs[0].seq, cs[1].seq), (1, 2));
    let c3 = b.add_criterion(e.id, "速くなる", "main").unwrap();
    assert_eq!(c3.seq, 3);
    let r = |seq, met, note: &str| CriterionResult {
        seq,
        met,
        note: note.into(),
    };
    // すべての条件の結果が要る・根拠が要る・無い番号は使えない
    assert!(b.report_criteria(e.id, &[r(1, true, "ok")]).is_err());
    assert!(
        b.report_criteria(e.id, &[r(1, true, "ok"), r(2, true, ""), r(3, true, "x")])
            .is_err()
    );
    assert!(
        b.report_criteria(
            e.id,
            &[
                r(1, true, "a"),
                r(2, true, "b"),
                r(3, true, "c"),
                r(9, true, "d")
            ]
        )
        .is_err()
    );
    b.report_criteria(
        e.id,
        &[
            r(1, true, "全部通った"),
            r(2, false, "未着手"),
            r(3, true, "2 倍"),
        ],
    )
    .unwrap();
    let cs = b.list_criteria(e.id).unwrap();
    assert_eq!(
        cs.iter().map(|c| c.state).collect::<Vec<_>>(),
        vec![
            CriterionState::Met,
            CriterionState::Unmet,
            CriterionState::Met
        ]
    );
    assert!(b.waive_criterion(e.id, 2, " ").is_err(), "理由が要る");
    b.waive_criterion(e.id, 2, "別の Epic でやる").unwrap();
    assert!(
        b.list_criteria(e.id)
            .unwrap()
            .iter()
            .all(Criterion::settled)
    );
    // 見送った条件は、次の報告に無くてもよく、報告でも変わらない
    b.report_criteria(e.id, &[r(1, true, "a"), r(3, true, "c")])
        .unwrap();
    assert_eq!(
        b.list_criteria(e.id).unwrap()[1].state,
        CriterionState::Waived
    );
}

#[test]
fn artifacts_are_kept_per_location() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    b.add_task(e.id, "作る", "", "epic-1").unwrap();
    let a = |loc: &str, note: &str, task| NewArtifact {
        epic_id: e.id,
        task_seq: task,
        kind: ArtifactKind::Data,
        location: loc.into(),
        note: note.into(),
        created_by: "epic-1".into(),
    };
    b.add_artifact(&a("/data/out", "最初", None)).unwrap();
    b.add_artifact(&a("/data/out", "書き直し", Some(1)))
        .unwrap();
    b.add_artifact(&a("/data/other", "", None)).unwrap();
    let list = b.list_artifacts(e.id).unwrap();
    assert_eq!(list.len(), 2, "同じ場所は 1 件にまとめる");
    assert_eq!(
        (list[0].note.as_str(), list[0].task_seq),
        ("書き直し", Some(1))
    );
    assert!(b.add_artifact(&a(" ", "", None)).is_err());
    assert!(b.add_artifact(&a("/x", "", Some(9))).is_err(), "無い Task");
}

#[test]
fn epic_flags_replace_meta_keys() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    assert!(b.take_checkpoint_request(e.id).unwrap().is_none());
    b.request_checkpoint(e.id, "前半").unwrap();
    assert_eq!(
        b.take_checkpoint_request(e.id).unwrap().as_deref(),
        Some("前半")
    );
    assert!(
        b.take_checkpoint_request(e.id).unwrap().is_none(),
        "取り出したら消える"
    );
    b.set_worktree_extras(e.id, &["data".into()]).unwrap();
    b.set_worktree_done(e.id, true).unwrap();
    b.set_cleanup_requested(e.id, true).unwrap();
    b.set_change_registered(e.id, true).unwrap();
    b.set_checkpoint_count(e.id, 2).unwrap();
    b.set_remote_notified(e.id).unwrap();
    let e = b.get_epic(e.id).unwrap();
    assert_eq!(e.worktree_extras, vec!["data"]);
    assert!(e.worktree_done && e.cleanup_requested && e.change_registered && e.remote_notified);
    assert_eq!(e.checkpoint_count, 2);
}

#[test]
fn reopen_a_done_epic() {
    let b = Board::open_in_memory().unwrap();
    let e = b
        .create_epic(&NewEpic {
            criteria: vec!["a".into(), "b".into()],
            ..epic("目標")
        })
        .unwrap();
    assert!(b.reopen_epic(e.id).is_err(), "完了していない");
    let r = |seq, met| CriterionResult {
        seq,
        met,
        note: "x".into(),
    };
    b.report_criteria(e.id, &[r(1, true), r(2, false)]).unwrap();
    b.waive_criterion(e.id, 2, "後で").unwrap();
    b.set_epic_agent(e.id, Some("epic-1")).unwrap();
    b.set_epic_state(e.id, EpicState::Done).unwrap();
    b.set_change_registered(e.id, true).unwrap();
    b.set_worktree_done(e.id, true).unwrap();
    let change = |cid: &str, head: &str| NewChange {
        epic_id: Some(e.id),
        repo: "/r".into(),
        branch: "b".into(),
        base_rev: "base".into(),
        head_rev: head.into(),
        change_id: cid.into(),
        title: "t".into(),
        base_branch: "main".into(),
        held: false,
    };
    let c = b.add_change(&change("c1", "abc123")).unwrap();
    // 前の Change がまだ積み上げ中なら、同じ Change に足す
    let again = b.reopen_epic(e.id).unwrap();
    assert_eq!(again.state, EpicState::Pending);
    assert!(again.agent.is_none() && again.finished_at.is_none());
    assert!(!again.change_registered && !again.worktree_done);
    assert_eq!(again.change_round, 0);
    // 見送った条件はそのまま
    assert_eq!(
        b.list_criteria(e.id).unwrap()[1].state,
        CriterionState::Waived
    );
    // 前の Change がマージ済みなら、新しい Change にして起点を進める
    b.set_epic_state(e.id, EpicState::Done).unwrap();
    b.set_change_state(c.id, ChangeState::Merged, None).unwrap();
    let again = b.reopen_epic(e.id).unwrap();
    assert_eq!(again.change_round, 1);
    assert_eq!(again.base_rev.as_deref(), Some("abc123"));
}

#[test]
fn usage_is_summed_per_run_and_day() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    let sample = |cost: f64, ms: i64, ctx: f64| UsageSample {
        session_id: Some("s1".into()),
        model: Some("m".into()),
        cost_usd: cost,
        duration_ms: ms,
        context_pct: Some(ctx),
    };
    b.start_run("epic-1", Some(e.id)).unwrap();
    b.record_usage("epic-1", Some(e.id), &sample(0.5, 1000, 10.0))
        .unwrap();
    b.record_usage("epic-1", Some(e.id), &sample(1.5, 3000, 40.0))
        .unwrap();
    b.record_usage("epic-1", Some(e.id), &sample(1.5, 3000, 20.0))
        .unwrap();
    // 別の会話で起動し直すと claude の累計は 0 から数え直す
    b.start_run("epic-1", Some(e.id)).unwrap();
    let other = |cost: f64, ms: i64| UsageSample {
        session_id: Some("s2".into()),
        ..sample(cost, ms, 5.0)
    };
    b.record_usage("epic-1", Some(e.id), &other(0.25, 500))
        .unwrap();
    // 1 回の起動の中で値が一時的に減っても、戻ったときに二重に数えない
    b.record_usage("epic-1", Some(e.id), &other(0.1, 100))
        .unwrap();
    b.record_usage("epic-1", Some(e.id), &other(0.35, 700))
        .unwrap();
    b.end_run("epic-1").unwrap();
    let runs = b.runs_for_epic(e.id).unwrap();
    assert_eq!(runs.len(), 2);
    assert!((runs[0].cost_usd - 1.5).abs() < 1e-9);
    assert_eq!(runs[0].duration_ms, 3000);
    assert_eq!(runs[0].context_max_pct, Some(40.0));
    assert!(runs[0].ended_at.is_some() && runs[1].ended_at.is_some());
    assert!((runs[1].cost_usd - 0.35).abs() < 1e-9);
    assert_eq!(runs[1].duration_ms, 700);
    let total = &b.usage_by_epic().unwrap()[&e.id];
    assert!((total.cost_usd - 1.85).abs() < 1e-9);
    assert_eq!(total.runs, 2);
    // Main session は Epic に属さず、日ごとに足し込む
    b.record_usage("main", None, &sample(2.0, 10, 1.0)).unwrap();
    let days = b.usage_days(1).unwrap();
    let main = days.iter().find(|d| d.agent == "main").unwrap();
    assert!((main.cost_usd - 2.0).abs() < 1e-9);
    let epic_day = days.iter().find(|d| d.agent == "epic-1").unwrap();
    assert!((epic_day.cost_usd - 1.85).abs() < 1e-9);
    assert_eq!(epic_day.epic_id, Some(e.id));
}

/// やり直し（epic_retry）で前の会話を再開すると、claude は前の会話の累計から数え始める。
/// それを新しい起動の分として数え直さない（Epic #266: #262 の $278 → $417）。
#[test]
fn resumed_session_does_not_recount_the_previous_total() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    let sample = |sid: &str, cost: f64| UsageSample {
        session_id: Some(sid.into()),
        model: Some("Opus 5.5".into()),
        cost_usd: cost,
        duration_ms: 0,
        context_pct: None,
    };
    b.start_run("epic-1", Some(e.id)).unwrap();
    b.record_usage("epic-1", Some(e.id), &sample("a", 100.0))
        .unwrap();
    // 会話の移り（continued-in）で会話の ID が変わり、値が一度下がってから戻る
    b.record_usage("epic-1", Some(e.id), &sample("b", 0.5))
        .unwrap();
    b.record_usage("epic-1", Some(e.id), &sample("b", 139.0))
        .unwrap();
    // やり直し: 新しい起動で会話 b を再開する
    b.start_run("epic-1", Some(e.id)).unwrap();
    b.record_usage("epic-1", Some(e.id), &sample("b", 139.0))
        .unwrap();
    b.record_usage("epic-1", Some(e.id), &sample("b", 144.5))
        .unwrap();
    let runs = b.runs_for_epic(e.id).unwrap();
    assert!(
        (runs[0].cost_usd - 139.0).abs() < 1e-9,
        "{}",
        runs[0].cost_usd
    );
    assert!(
        (runs[1].cost_usd - 5.5).abs() < 1e-9,
        "{}",
        runs[1].cost_usd
    );
    assert!((b.usage_by_epic().unwrap()[&e.id].cost_usd - 144.5).abs() < 1e-9);
}

/// 中継が数えた料金（トークン数 × 単価）があれば、statusLine の累計より優先する。
#[test]
fn relay_cost_takes_precedence_over_status_line() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    b.start_run("epic-1", Some(e.id)).unwrap();
    b.record_usage(
        "epic-1",
        Some(e.id),
        &UsageSample {
            session_id: Some("s".into()),
            cost_usd: 9.0,
            ..Default::default()
        },
    )
    .unwrap();
    let t = Tokens {
        input: 10,
        output: 5,
        cache_read: 100,
        cache_write: 1,
        cache_write_1h: 0,
    };
    b.add_tokens("epic-1", Some(e.id), t, 0.25).unwrap();
    b.add_tokens("epic-1", Some(e.id), t, 0.5).unwrap();
    let run = &b.runs_for_epic(e.id).unwrap()[0];
    assert!((run.cost_usd - 0.75).abs() < 1e-9);
    assert_eq!(run.tokens.input, 20);
    let total = &b.usage_by_epic().unwrap()[&e.id];
    assert!((total.cost_usd - 0.75).abs() < 1e-9);
    let day = &b.usage_days(1).unwrap()[0];
    assert!((day.cost_usd - 0.75).abs() < 1e-9);
    assert_eq!(day.tokens.output, 10);
}

/// 料金を数え始める前の記録は、開いたときにトークン数 × 単価で埋める（5 分の書きとして）。
#[test]
fn old_rows_are_filled_from_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let b = Board::open(&path).unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    b.start_run("epic-1", Some(e.id)).unwrap();
    b.record_usage(
        "epic-1",
        Some(e.id),
        &UsageSample {
            session_id: Some("s".into()),
            model: Some("Opus 5.5".into()),
            cost_usd: 417.0,
            ..Default::default()
        },
    )
    .unwrap();
    // 古い ccc2 が書いた形（料金の列は NULL）
    b.conn
        .execute_batch(
            "UPDATE usage_runs SET input_tokens = 1000000, output_tokens = 1000000,
                    cache_read_tokens = 1000000, cache_write_tokens = 1000000;
             INSERT INTO usage_daily (day, agent, epic_id, cost_usd, input_tokens)
             VALUES ('2026-01-01', 'epic-1', 1, 417, 1000000);",
        )
        .unwrap();
    drop(b);
    let b = Board::open(&path).unwrap();
    let run = &b.runs_for_epic(e.id).unwrap()[0];
    // Opus 5.5: 4 + 20 + 0.2 + 5（5 分の書き）
    assert!((run.cost_usd - 29.2).abs() < 1e-9, "{}", run.cost_usd);
    let old: f64 = b
        .conn
        .query_row(
            "SELECT api_cost_usd FROM usage_daily WHERE day = '2026-01-01'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!((old - 4.0).abs() < 1e-9);
}

#[test]
fn several_processes_can_create_the_board_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let p = path.clone();
            std::thread::spawn(move || Board::open(&p).is_ok())
        })
        .collect();
    assert!(hs.into_iter().all(|h| h.join().unwrap()));
}

fn review(epic_id: i64, task_seq: i64, kind: ReviewKind) -> NewReview {
    NewReview {
        epic_id,
        task_seq,
        kind,
        url: Some("http://127.0.0.1:8080/".into()),
        files: vec!["/tmp/a.md".into()],
        note: "見た目を確認してほしい".into(),
        created_by: format!("epic-{epic_id}"),
        base: Some("abc1234".into()),
        head: None,
        base_note: None,
        head_note: None,
        fork_base: None,
    }
}

#[test]
fn diff_review_returns_line_comments_to_the_agent() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("文書")).unwrap();
    let t = b.add_task(e.id, "手引きを直す", "", "epic-1").unwrap();
    let mut req = review(e.id, t.seq, ReviewKind::Diff);
    req.files = vec!["/w/docs/a.md".into(), "/w/src/gone.rs".into()];
    for bad in ["", "-p", "a b", "x;rm"] {
        req.base = Some(bad.into());
        assert!(b.request_review(&req).is_err(), "基準 {bad:?}");
    }
    req.base = Some("abc1234".into());
    req.head = Some("--output=x".into());
    assert!(b.request_review(&req).is_err(), "先も確かめる");
    req.head = Some("HEAD~1".into());
    let r = b.request_review(&req).unwrap();
    assert_eq!(r.kind, ReviewKind::Diff);
    assert_eq!(r.base.as_deref(), Some("abc1234"));
    assert_eq!(r.head.as_deref(), Some("HEAD~1"));
    assert_eq!(r.files.len(), 2);
    assert_eq!(b.get_task(e.id, t.seq).unwrap().state, TaskState::Waiting);
    let n = b.pending_main_notifications().unwrap();
    assert!(n[0].body.contains("Diff"));

    let lines = vec![
        LineComment {
            file: "docs/a.md".into(),
            line: 12,
            old: false,
            text: "ここは「選ぶ」に\nそろえて".into(),
            full: false,
        },
        LineComment {
            file: "src/gone.rs".into(),
            line: 3,
            old: true,
            text: "消さないで".into(),
            full: false,
        },
        LineComment {
            file: "docs/a.md".into(),
            line: 1,
            old: false,
            text: "  ".into(),
            full: false,
        },
    ];
    // 全体のコメントが無くても、行ごとのコメントがあれば差し戻せる
    let done = b
        .resolve_review_with_lines(r.id, false, "", &lines, "human")
        .unwrap();
    assert_eq!(done.state, ReviewState::ChangesRequested);
    assert_eq!(done.line_comments.len(), 2, "空のコメントは捨てる");
    assert_eq!(done.line_comments[1].place(), "src/gone.rs:3（変更前）");
    assert_eq!(b.get_task(e.id, t.seq).unwrap().state, TaskState::Doing);
    let sent = b.pending_outbox().unwrap();
    let msg = &sent
        .iter()
        .find(|o| o.target == e.agent_name())
        .unwrap()
        .text;
    assert!(msg.contains("直してほしい点があります"), "{msg}");
    assert!(
        msg.contains("- docs/a.md:12: ここは「選ぶ」に\n    そろえて"),
        "{msg}"
    );
    assert!(
        msg.contains("- src/gone.rs:3（変更前）: 消さないで"),
        "{msg}"
    );
    // 記録（Main session への知らせ）には件数だけ
    let n = b.pending_main_notifications().unwrap();
    assert!(n.iter().any(|m| m.body.contains("行ごとのコメント 2 件")));
    // 読み直しても残る
    assert_eq!(
        b.get_review(r.id).unwrap().line_comments,
        done.line_comments
    );
}

/// 範囲を絞った Diff のレビュー: 範囲が知らせと結果に出て、全体の差分で付けたコメントは見分けられる。
/// since=last_review の起点は、同じ Task の人間が答えたいちばん新しい Diff のレビュー。
#[test]
fn narrowed_diff_review_carries_its_range() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("文書")).unwrap();
    let t = b.add_task(e.id, "手引きを直す", "", "epic-1").unwrap();
    let fork = "a".repeat(40);
    let first = "b".repeat(40);
    let second = "c".repeat(40);
    let mut req = review(e.id, t.seq, ReviewKind::Diff);
    req.files = vec!["/w/docs/a.md".into()];
    req.base = Some(fork.clone());
    req.head = Some(first);
    req.fork_base = Some(fork.clone());
    req.base_note = Some("Epic のブランチの分岐元".into());
    let r1 = b.request_review(&req).unwrap();
    assert!(!r1.narrowed(), "起点が分岐元なら絞っていない");
    assert!(
        b.last_answered_diff_review(e.id, t.seq).unwrap().is_none(),
        "答える前は無い"
    );
    b.resolve_review(r1.id, false, "直して", "human").unwrap();
    // 取り下げたものは前回のレビューにしない
    req.head = Some("d".repeat(40));
    let w = b.request_review(&req).unwrap();
    req.head = Some(second);
    let prev = b.last_answered_diff_review(e.id, t.seq).unwrap().unwrap();
    assert_eq!(prev.id, r1.id);
    req.base = prev.head.clone();
    req.base_note = Some(format!("前回のレビュー #{} の時点", prev.id));
    req.head_note = Some("依頼の時点の作業ディレクトリ".into());
    let r2 = b.request_review(&req).unwrap();
    assert_eq!(b.get_review(w.id).unwrap().state, ReviewState::Withdrawn);
    assert!(r2.narrowed());
    assert_eq!(
        r2.range_text(),
        format!(
            "bbbbbbbbbb（前回のレビュー #{} の時点）..cccccccccc（依頼の時点の作業ディレクトリ）",
            r1.id
        )
    );
    let n = b.pending_main_notifications().unwrap();
    assert!(
        n.iter()
            .any(|m| m.body.contains("範囲を絞っています: bbbbbbbbbb")),
        "{n:?}"
    );
    let lines = vec![
        LineComment {
            file: "docs/a.md".into(),
            line: 4,
            old: false,
            text: "ここ".into(),
            full: false,
        },
        LineComment {
            file: "docs/a.md".into(),
            line: 9,
            old: true,
            text: "全体で見て".into(),
            full: true,
        },
    ];
    let done = b
        .resolve_review_with_lines(r2.id, false, "", &lines, "human")
        .unwrap();
    assert!(done.line_comments[1].full);
    let msg = b
        .pending_outbox()
        .unwrap()
        .into_iter()
        .rev()
        .find(|o| o.target == e.agent_name())
        .unwrap()
        .text;
    assert!(
        msg.contains("差分の範囲: bbbbbbbbbb（前回のレビュー"),
        "{msg}"
    );
    assert!(msg.contains("aaaaaaaaaa.. の差分の行"), "{msg}");
    assert!(msg.contains("- docs/a.md:4: ここ"), "{msg}");
    assert!(
        msg.contains("- docs/a.md:9（変更前）（分岐元からの全体の差分）: 全体で見て"),
        "{msg}"
    );
    // 絞っていない依頼では full は付けない
    req.base = Some(fork);
    let r3 = b.request_review(&req).unwrap();
    let d3 = b
        .resolve_review_with_lines(r3.id, true, "", &lines, "human")
        .unwrap();
    assert!(d3.line_comments.iter().all(|l| !l.full));
}

#[test]
fn review_request_puts_the_task_on_hold_and_tells_main() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("画面")).unwrap();
    let t = b.add_task(e.id, "一覧の画面", "", "epic-1").unwrap();
    let r = b
        .request_review(&review(e.id, t.seq, ReviewKind::Web))
        .unwrap();
    assert_eq!(r.state, ReviewState::Requested);
    assert!(r.files.is_empty(), "web の依頼にはファイルを残さない");
    let task = b.get_task(e.id, t.seq).unwrap();
    assert_eq!(task.state, TaskState::Waiting);
    assert!(task.wait_reason.contains(&format!("レビュー #{}", r.id)));
    let n = b.pending_main_notifications().unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].kind, MessageKind::Review);
    assert!(n[0].body.contains("http://127.0.0.1:8080/"));
    assert_eq!(b.open_reviews().unwrap().len(), 1);

    // 同じ Task で依頼し直すと、前の依頼は取り下げになる
    let r2 = b
        .request_review(&review(e.id, t.seq, ReviewKind::Files))
        .unwrap();
    assert_eq!(b.get_review(r.id).unwrap().state, ReviewState::Withdrawn);
    assert_eq!(r2.url, None);
    assert_eq!(b.open_reviews().unwrap().len(), 1);
}

#[test]
fn review_request_checks_the_target() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("画面")).unwrap();
    let t = b.add_task(e.id, "x", "", "epic-1").unwrap();
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "http://",
        "http:///x",
        "http://a b",
        "",
    ] {
        let mut r = review(e.id, t.seq, ReviewKind::Web);
        r.url = Some(url.into());
        assert!(b.request_review(&r).is_err(), "{url}");
    }
    let mut r = review(e.id, t.seq, ReviewKind::Files);
    r.files = vec!["relative.md".into()];
    assert!(b.request_review(&r).is_err(), "相対パスは受け付けない");
    r.files = vec![];
    assert!(b.request_review(&r).is_err());
    let mut r = review(e.id, t.seq, ReviewKind::Files);
    r.note = " ".into();
    assert!(b.request_review(&r).is_err(), "見てほしいことが要る");
    assert!(
        b.request_review(&review(e.id, 99, ReviewKind::Files))
            .is_err()
    );
    assert!(valid_review_url("HTTPS://example.com/x?y=1"));
}

#[test]
fn resolving_a_review_resumes_the_task_and_reaches_the_agent() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("画面")).unwrap();
    let t = b.add_task(e.id, "x", "", "epic-1").unwrap();
    let r = b
        .request_review(&review(e.id, t.seq, ReviewKind::Files))
        .unwrap();
    b.mark_main_notified(&[b.pending_main_notifications().unwrap()[0].id])
        .unwrap();
    assert!(
        b.resolve_review(r.id, false, " ", "human").is_err(),
        "差し戻しにはコメントが要る"
    );
    let done = b
        .resolve_review(r.id, false, "余白を広げて", "human")
        .unwrap();
    assert_eq!(done.state, ReviewState::ChangesRequested);
    assert_eq!(done.responded_by.as_deref(), Some("human"));
    assert_eq!(b.get_task(e.id, t.seq).unwrap().state, TaskState::Doing);
    let sent = b.pending_outbox().unwrap();
    assert!(
        sent.iter().any(|o| o.target == e.agent_name()
            && o.text.contains("直してほしい点があります: 余白を広げて"))
    );
    // 人間の判断として残り、Main session にも知らせる
    let n = b.pending_main_notifications().unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].kind, MessageKind::Judgment);
    assert!(n[0].by_human());
    assert!(
        b.resolve_review(r.id, true, "", "human").is_err(),
        "二度は返せない"
    );

    // Main session が人間から聞いて返したものは、Main session には知らせ直さない
    let r2 = b
        .request_review(&review(e.id, t.seq, ReviewKind::Files))
        .unwrap();
    b.mark_main_notified(
        &b.pending_main_notifications()
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    b.resolve_review(r2.id, true, "", "main").unwrap();
    assert!(b.pending_main_notifications().unwrap().is_empty());
}

#[test]
fn closing_the_task_or_epic_withdraws_open_reviews() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("画面")).unwrap();
    let t1 = b.add_task(e.id, "a", "", "epic-1").unwrap();
    let t2 = b.add_task(e.id, "b", "", "epic-1").unwrap();
    let r1 = b
        .request_review(&review(e.id, t1.seq, ReviewKind::Files))
        .unwrap();
    let r2 = b
        .request_review(&review(e.id, t2.seq, ReviewKind::Files))
        .unwrap();
    b.update_task(
        e.id,
        t1.seq,
        &TaskUpdate {
            state: Some(TaskState::Dropped),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(b.get_review(r1.id).unwrap().state, ReviewState::Withdrawn);
    assert_eq!(b.get_review(r2.id).unwrap().state, ReviewState::Requested);
    b.set_epic_state(e.id, EpicState::Cancelled).unwrap();
    assert_eq!(b.get_review(r2.id).unwrap().state, ReviewState::Withdrawn);
    assert!(b.open_reviews().unwrap().is_empty());
}

/// 版 30（知らせた印の列が無い）の DB の送信待ちも、移行した後に読める（印は無い）
#[test]
fn v30_outbox_reads_without_the_late_notice_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        let steps = crate::schema::LAYOUT.steps;
        crate::migrate::Layout {
            // 版 31（late_noticed_at）と、その後の版を除く
            steps: &steps[..(30 - crate::schema::LAYOUT.base_version) as usize],
            ..crate::schema::LAYOUT
        }
        .apply(&c)
        .unwrap();
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 30);
        c.execute_batch(
            "INSERT INTO outbox (target, text, created_at) VALUES ('epic-1', '古い入力', 0);",
        )
        .unwrap();
    }
    let b = Board::open(&path).unwrap();
    let items = b.pending_outbox().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "古い入力");
    assert!(items[0].late_noticed_at.is_none());
    assert!(b.outbox_late_noticed(items[0].id).unwrap());
    assert!(b.pending_outbox().unwrap()[0].late_noticed_at.is_some());
}

/// 版 6（base だけ）の DB に入っていた Task と Bundle が、移行した後も読める（完了条件は空・mode は pr）
#[test]
fn v6_database_keeps_tasks_and_bundles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        crate::migrate::Layout {
            steps: &[],
            ..crate::schema::LAYOUT
        }
        .apply(&c)
        .unwrap();
        c.execute_batch(
            "INSERT INTO epics (id, title, state, created_by, created_at, updated_at)
               VALUES (1, 'e', 'running', 'main', 0, 0);
             INSERT INTO tasks (epic_id, seq, title, detail, state, created_by, created_at, updated_at)
               VALUES (1, 1, '古い Task', '', 'doing', 'epic-1', 0, 0);
             INSERT INTO bundles (repo, title, change_ids, state, created_by, created_at, updated_at)
               VALUES ('/r', 'b', '[]', 'proposed', 'main', 0, 0);",
        )
        .unwrap();
    }
    let b = Board::open(&path).unwrap();
    let t = b.get_task(1, 1).unwrap();
    assert_eq!(t.title, "古い Task");
    // 古い Epic も読める（やり直しの説明は無い）
    let e = b.get_epic(1).unwrap();
    assert_eq!(e.state, EpicState::Running);
    assert!(e.retry_brief.is_none());
    assert_eq!((t.goal.as_str(), t.result.as_str()), ("", ""));
    assert!(t.covers.is_empty());
    // 終わっていない Bundle は移行で却下にした（行は残る）
    let (state, result): (String, String) = b
        .conn
        .query_row("SELECT state, result FROM bundles", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(state, "rejected");
    assert!(result.contains("Bundle を外したため"), "{result}");
    // 完了条件の無い古い Task は、結果なしで done にできる
    b.update_task(
        1,
        1,
        &TaskUpdate {
            state: Some(TaskState::Done),
            ..Default::default()
        },
    )
    .unwrap();
}

/// Task の完了条件: done には結果が要る。covers で覆う Task がすべて done なら、Epic の完了条件はその結果で満たされる
#[test]
fn task_goals_fill_epic_criteria() {
    let b = Board::open_in_memory().unwrap();
    let e = b
        .create_epic(&NewEpic {
            criteria: vec!["A ができる".into(), "B ができる".into()],
            ..NewEpic::new("e", "g")
        })
        .unwrap();
    let mk = |title: &str, covers: Vec<i64>| {
        b.add_task_with(
            e.id,
            &NewTask {
                title: title.into(),
                goal: format!("{title} のテストが通る"),
                covers,
                created_by: "epic-1".into(),
                ..Default::default()
            },
        )
    };
    assert!(mk("x", vec![3]).is_err(), "無い完了条件は覆えない");
    let a1 = mk("a1", vec![1]).unwrap();
    let a2 = mk("a2", vec![1, 1]).unwrap();
    assert_eq!(a2.covers, vec![1]);
    let other = mk("b", vec![2]).unwrap();
    let done = |seq: i64, result: &str| {
        b.update_task(
            e.id,
            seq,
            &TaskUpdate {
                state: Some(TaskState::Done),
                result: Some(result.into()),
                ..Default::default()
            },
        )
    };
    assert!(done(a1.seq, "").is_err(), "結果が要る");
    done(a1.seq, "cargo test a1 が通った").unwrap();
    assert!(
        b.criteria_from_tasks(e.id).unwrap().is_empty(),
        "a2 が残っている"
    );
    // 取り下げた Task は数えない
    b.update_task(
        e.id,
        a2.seq,
        &TaskUpdate {
            state: Some(TaskState::Dropped),
            result: Some("a1 で済んだ".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let got = b.criteria_from_tasks(e.id).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].seq, 1);
    assert!(got[0].met && got[0].note.contains("cargo test a1 が通った"));
    // 条件 2 は Task が終わっていないので埋まらない
    assert!(!got.iter().any(|c| c.seq == 2));
    let _ = other;
}

#[test]
fn retry_a_failed_epic_keeps_tasks_and_the_worktree() {
    let b = Board::open_in_memory().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    let w = wt.path().display().to_string();
    b.set_epic_workdir(e.id, &w, Some("ccc/x/epic-1"), Some("base"))
        .unwrap();
    b.add_task(e.id, "済んだ作業", "", "epic-1").unwrap();
    b.add_task(e.id, "途中の作業", "", "epic-1").unwrap();
    let to = |s| TaskUpdate {
        state: Some(s),
        ..Default::default()
    };
    b.update_task(e.id, 1, &to(TaskState::Done)).unwrap();
    b.update_task(e.id, 2, &to(TaskState::Doing)).unwrap();
    b.set_epic_agent(e.id, Some("epic-1")).unwrap();
    // 実行中・完了の Epic はやり直せない（完了は開き直す）
    b.set_epic_state(e.id, EpicState::Running).unwrap();
    let err = b.retry_epic_by(e.id, "main", "").unwrap_err();
    assert!(err.to_string().contains("実行中"), "{err}");
    assert!(b.reopen_epic(e.id).is_err(), "失敗の前は開き直せない");
    b.set_epic_state(e.id, EpicState::Failed).unwrap();
    assert!(
        b.reopen_epic(e.id).is_err(),
        "失敗は開き直しではなくやり直し"
    );
    b.add_message(&NewMessage {
        epic_id: Some(e.id),
        kind: MessageKind::Failure,
        author: "ccc".into(),
        body: "Epic Agent が報告をせずに終了しました。".into(),
        reference: None,
        notify_main: true,
    })
    .unwrap();
    let again = b
        .retry_epic_by(e.id, "main", "テストを直してから続ける")
        .unwrap();
    // 同じ番号・worktree・ブランチのまま待機に戻る（起動は ready_epics の順に乗る）
    assert_eq!(again.id, e.id);
    assert_eq!(again.state, EpicState::Pending);
    assert_eq!(again.workdir.as_deref(), Some(w.as_str()));
    assert_eq!(again.branch.as_deref(), Some("ccc/x/epic-1"));
    assert!(again.agent.is_none() && again.finished_at.is_none());
    assert!(b.ready_epics().unwrap().iter().any(|r| r.id == e.id));
    // 終わった Task は終わったまま、途中の Task も途中のまま
    let tasks = b.list_tasks(e.id).unwrap();
    assert_eq!(tasks[0].state, TaskState::Done);
    assert_eq!(tasks[1].state, TaskState::Doing);
    // 記録が残り、起動時に渡す説明に失敗の理由と追加の指示が入る
    let last = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_eq!(last.author, "main");
    assert!(
        last.body.contains("失敗した Epic をやり直しました")
            && last.body.contains("テストを直して"),
        "{}",
        last.body
    );
    let brief = again.retry_brief.unwrap();
    assert!(
        brief.contains("報告をせずに終了しました") && brief.contains("テストを直してから続ける"),
        "{brief}"
    );
    b.clear_retry_brief(e.id).unwrap();
    assert!(b.get_epic(e.id).unwrap().retry_brief.is_none());
}

#[test]
fn retry_a_cancelled_epic_without_a_reason() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("中止")).unwrap();
    b.set_epic_state(e.id, EpicState::Cancelled).unwrap();
    b.add_message(&NewMessage {
        epic_id: Some(e.id),
        kind: MessageKind::Judgment,
        author: "human".into(),
        body: "人間が中止しました。".into(),
        reference: None,
        notify_main: true,
    })
    .unwrap();
    // 理由は任意（worktree の無い Epic は cwd で続ける）
    let again = b.retry_epic_by(e.id, "human", " ").unwrap();
    assert_eq!(again.state, EpicState::Pending);
    let brief = again.retry_brief.unwrap();
    assert!(
        brief.contains("中止") && !brief.contains("追加の指示"),
        "{brief}"
    );
    let last = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_eq!(last.body, "人間が中止した Epic をやり直しました。");
    assert!(last.notify_main != 0 && last.kind == MessageKind::Judgment);
}

#[test]
fn an_epic_cannot_be_retried_without_its_worktree() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("目標")).unwrap();
    b.set_epic_workdir(e.id, "/nonexistent/ccc2-epic", Some("ccc/x/epic-1"), None)
        .unwrap();
    b.set_epic_state(e.id, EpicState::Failed).unwrap();
    let err = b.retry_epic_by(e.id, "main", "続き").unwrap_err();
    assert!(err.to_string().contains("片付けられている"), "{err}");
    let wt = tempfile::tempdir().unwrap();
    b.set_epic_workdir(e.id, &wt.path().display().to_string(), Some("b"), None)
        .unwrap();
    b.set_worktree_done(e.id, true).unwrap();
    assert!(
        b.retry_epic_by(e.id, "main", "").is_err(),
        "片付け済みの印がある"
    );
    let e = b.get_epic(e.id).unwrap();
    assert_eq!(e.state, EpicState::Failed);
    assert!(e.retry_brief.is_none());
    // 記録は残らない
    assert!(
        !b.messages_for_epic(e.id)
            .unwrap()
            .iter()
            .any(|m| m.body.contains("やり直しました"))
    );
}

#[test]
fn open_changes_exclude_merged_and_dropped() {
    let b = Board::open_in_memory().unwrap();
    let mk = |id: &str| NewChange {
        epic_id: None,
        repo: "/r".into(),
        branch: format!("br-{id}"),
        base_rev: "a".into(),
        head_rev: "c".into(),
        change_id: id.into(),
        title: id.into(),
        base_branch: "main".into(),
        held: false,
    };
    let c1 = b.add_change(&mk("x1")).unwrap();
    let c2 = b.add_change(&mk("x2")).unwrap();
    // マージ済みと取り下げだけなら 0 件（ヘッダーの数の不具合）
    b.set_change_state(c1.id, ChangeState::Merged, None)
        .unwrap();
    b.drop_change(c2.id, "要らなくなった", "main").unwrap();
    assert_eq!(count_open_changes(&b.list_changes().unwrap()), 0);
    // マージ待ちとマージの確認待ちは数える
    let c3 = b.add_change(&mk("x3")).unwrap();
    let c4 = b.add_change(&mk("x4")).unwrap();
    b.set_change_state(c4.id, ChangeState::Held, None).unwrap();
    assert_eq!(b.get_change(c3.id).unwrap().state, ChangeState::Stacked);
    assert_eq!(count_open_changes(&b.list_changes().unwrap()), 2);
    // 判定の表
    for s in ChangeState::ALL {
        let want = matches!(s, ChangeState::Stacked | ChangeState::Held);
        assert_eq!(s.is_open(), want, "{s:?}");
    }
}

/// 取り下げの記録の文をそのまま確かめる（組み替えで変えないため）。
#[test]
fn drop_change_writes_the_same_text() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("元")).unwrap();
    let mk = |id: &str| NewChange {
        epic_id: Some(e.id),
        repo: "/r".into(),
        branch: format!("br-{id}"),
        base_rev: "a".into(),
        head_rev: "c".into(),
        change_id: id.into(),
        title: id.into(),
        base_branch: "main".into(),
        held: false,
    };
    let c1 = b.add_change(&mk("x1")).unwrap();
    let c2 = b.add_change(&mk("x2")).unwrap();
    let c3 = b.add_change(&mk("x3")).unwrap();
    let _ = c2;
    // Main session が取り下げる
    b.drop_change(c1.id, " 重複 ", "main").unwrap();
    let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_eq!(
        m.body,
        "Main sessionが Change #1「x1」を取り下げました。理由: 重複（ブランチ br-x1 は残します）"
    );
    assert_eq!(m.kind, MessageKind::System);
    assert_eq!(m.author, "main");
    assert_eq!(m.notify_main, 0);
    assert_eq!(m.reference.as_deref(), Some("change:1"));

    // 人間が取り下げる
    b.drop_change(c3.id, "要らない", "human").unwrap();
    let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
    assert_eq!(
        m.body,
        "人間が Change #3「x3」を取り下げました。理由: 要らない（ブランチ br-x3 は残します）"
    );
    assert_eq!(m.kind, MessageKind::Judgment);
    assert_eq!(m.author, "human");
    assert_ne!(m.notify_main, 0);
}

/// 開き直し・やり直しの記録の文・種類・Main session への知らせ・送信待ちをそのまま確かめる。
#[test]
fn reopen_and_retry_write_the_same_text() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("元")).unwrap();
    let last = |b: &Board| b.messages_for_epic(e.id).unwrap().pop().unwrap();

    b.set_epic_state(e.id, EpicState::Done).unwrap();
    b.reopen_epic_by(e.id, "main", " 続き ").unwrap();
    let m = last(&b);
    assert_eq!(m.body, "Main sessionが Epic を開き直しました。続き");
    assert_eq!(m.kind, MessageKind::System);
    assert_eq!(m.notify_main, 0);
    let o = b.pending_outbox().unwrap().pop().unwrap();
    assert_eq!(o.target, e.agent_name());
    assert_eq!(
        o.text,
        "[ccc] Main sessionが Epic #1 を開き直しました。理由と続けてやること: 続き"
    );

    b.set_epic_state(e.id, EpicState::Done).unwrap();
    b.reopen_epic_by(e.id, "human", "見直し").unwrap();
    let m = last(&b);
    assert_eq!(m.body, "人間が Epic を開き直しました。見直し");
    assert_eq!(m.kind, MessageKind::Judgment);
    assert_ne!(m.notify_main, 0);
    let o = b.pending_outbox().unwrap().pop().unwrap();
    assert_eq!(
        o.text,
        "[ccc] 人間が Epic #1 を開き直しました。理由と続けてやること: 見直し"
    );

    b.set_epic_state(e.id, EpicState::Failed).unwrap();
    b.retry_epic_by(e.id, "human", " 直した ").unwrap();
    let m = last(&b);
    assert_eq!(
        m.body,
        "人間が失敗した Epic をやり直しました。理由と追加の指示: 直した"
    );
    assert_eq!(m.kind, MessageKind::Judgment);
    assert_ne!(m.notify_main, 0);

    b.set_epic_state(e.id, EpicState::Cancelled).unwrap();
    b.retry_epic_by(e.id, "main", "").unwrap();
    let m = last(&b);
    assert_eq!(m.body, "Main sessionが中止した Epic をやり直しました。");
    assert_eq!(m.kind, MessageKind::System);
    assert_eq!(m.notify_main, 0);
}

/// 4 つの保存先は、無いディレクトリを作って開き、WAL で書く。Exchange は古い版を退避する。
#[test]
fn stores_open_in_a_new_dir_with_wal() {
    let dir = tempfile::tempdir().unwrap();
    let wal = |p: &Path| -> String {
        let c = rusqlite::Connection::open(p).unwrap();
        c.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap()
    };
    let p = dir.path().join("a/b/board.db");
    Board::open(&p).unwrap();
    assert_eq!(wal(&p), "wal");
    let p = dir.path().join("c/chat.db");
    ChatStore::open(&p).unwrap();
    assert_eq!(wal(&p), "wal");
    let p = dir.path().join("d/rules.db");
    CommonRules::open(&p).unwrap();
    assert_eq!(wal(&p), "wal");
    let p = dir.path().join("e/exchange.db");
    {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE old (x); PRAGMA user_version = 1;")
            .unwrap();
    }
    Exchange::open(&p).unwrap();
    assert_eq!(wal(&p), "wal");
    assert!(dir.path().join("e/exchange.v1.bak.db").exists());
}

/// `transaction` の中で Err を返すと、中の書き込み（Board の関数が自分でまとめている書き込みも）が何も残らない。
#[test]
fn transaction_rolls_back_everything_on_error() {
    let b = Board::open_in_memory().unwrap();
    let mut n = epic("a");
    n.criteria = vec!["c1".into()];
    let t = b.create_epic(&n).unwrap();
    let before = b.recent_messages(100).unwrap().len();
    let r: std::result::Result<(), Error> = b.transaction(|| {
        // report_criteria は中で自分の書き込みをまとめる（入れ子になる）
        b.report_criteria(
            t.id,
            &[CriterionResult {
                seq: 1,
                met: true,
                note: "ok".into(),
            }],
        )?;
        b.set_epic_state(t.id, EpicState::Reported)?;
        b.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Report,
            author: "epic-1".into(),
            body: "done".into(),
            reference: None,
            notify_main: true,
        })?;
        b.enqueue("epic-1", "x")?;
        Err(Error::Invalid("途中で失敗".into()))
    });
    assert!(r.is_err());
    assert_eq!(b.get_epic(t.id).unwrap().state, EpicState::Pending);
    assert_eq!(
        b.list_criteria(t.id).unwrap()[0].state,
        CriterionState::Open
    );
    assert_eq!(b.recent_messages(100).unwrap().len(), before);
    assert!(b.pending_main_notifications().unwrap().is_empty());
    assert!(b.pending_outbox().unwrap().is_empty());
    // 取り消したあとも普通に書ける（トランザクションが開いたまま残らない）
    b.set_epic_state(t.id, EpicState::Running).unwrap();
    assert_eq!(b.get_epic(t.id).unwrap().state, EpicState::Running);
}

/// 成功すれば全部残る。入れ子にしても、内側の失敗は内側だけを取り消す。
#[test]
fn transaction_commits_and_nests() {
    let b = Board::open_in_memory().unwrap();
    let t = b.create_epic(&epic("a")).unwrap();
    let r: std::result::Result<i64, Error> = b.transaction(|| {
        b.set_epic_state(t.id, EpicState::Running)?;
        let inner: std::result::Result<(), Error> = b.transaction(|| {
            b.set_epic_title(t.id, "取り消される")?;
            Err(Error::Invalid("内側で失敗".into()))
        });
        assert!(inner.is_err());
        b.transaction(|| b.set_epic_priority(t.id, Priority::High))?;
        Ok(7)
    });
    assert_eq!(r.unwrap(), 7);
    let e = b.get_epic(t.id).unwrap();
    assert_eq!(e.state, EpicState::Running);
    assert_eq!(e.title, "a");
    assert_eq!(e.priority, Priority::High);
}

#[test]
fn notification_ledger_does_not_repeat_open_keys() {
    let b = Board::open_in_memory().unwrap();
    let n = NewNotification {
        key: "epic:3:reported".into(),
        event: NotifyEvent::EpicReported,
        epic_id: Some(3),
        bundle_id: None,
        text: "[A] p の #3 が確認待ちで停止中".into(),
    };
    let id = b.notification_open(&n, false).unwrap().unwrap();
    // 片付いていない間、同じ key は書かない
    assert_eq!(b.notification_open(&n, false).unwrap(), None);
    assert_eq!(b.notifications_pending(Dest::Mac).unwrap().len(), 1);
    b.notification_mark(id, Dest::Mac, 100).unwrap();
    assert!(b.notifications_pending(Dest::Mac).unwrap().is_empty());
    assert_eq!(b.notifications_pending(Dest::Slack).unwrap().len(), 1);
    // 片付いたら消す対象になり、同じ key でもう一度起きれば新しい行になる
    b.notification_resolve(id).unwrap();
    assert_eq!(b.notifications_to_dismiss().unwrap()[0].id, id);
    b.notification_mark(id, Dest::Mac, DISMISSED).unwrap();
    assert!(b.notifications_to_dismiss().unwrap().is_empty());
    let again = b.notification_open(&n, false).unwrap().unwrap();
    assert_ne!(again, id);
    // 黙って書いたものは、どの先にも出さない
    let s = NewNotification {
        key: "bundle-proposed:1".into(),
        event: NotifyEvent::BundleProposed,
        ..n
    };
    let sid = b.notification_open(&s, true).unwrap().unwrap();
    let got = b.notification_get(sid).unwrap();
    assert_eq!((got.mac_at, got.slack_at), (Some(SKIPPED), Some(SKIPPED)));
    // 古い片付いた行を消す（消していない macOS の通知がある行は残す）
    b.notification_resolve(sid).unwrap();
    assert_eq!(b.notifications_prune(now_ms() + 1).unwrap(), 2);
    assert_eq!(b.notifications_open().unwrap().len(), 1);
}

#[test]
fn project_dir_overlap_and_creator_are_checked_and_kept() {
    let b = Board::open_in_memory().unwrap();
    let np = |name: &str, host: Option<&str>, dir: &str| NewProject {
        name: name.into(),
        host: host.map(str::to_string),
        dir: dir.into(),
        ..Default::default()
    };
    let web = b.create_project(&np("web", None, "/src/web")).unwrap();
    assert_eq!(web.created_by, PROJECT_BY_HUMAN);
    // 同じ場所（末尾の / は区別しない）は作れない。接続先が違えば別の場所
    let e = b
        .create_project(&np("web2", None, "/src/web/"))
        .unwrap_err();
    assert!(
        e.to_string().contains("Project「web」が使っています"),
        "{e}"
    );
    b.create_project(&np("webdev", Some("dev"), "/src/web"))
        .unwrap();
    let m = b
        .create_project_by(&np("m", None, "/src/m"), PROJECT_BY_MAIN)
        .unwrap();
    assert!(m.by_main());
    assert!(b.get_project(m.id).unwrap().by_main());
    // 名前を直すだけなら、同じ場所のままで保存できる
    b.update_project(web.id, &np("web3", None, "/src/web"))
        .unwrap();
}

#[test]
fn local_project_dir_place_is_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = base.join("ccc2");
    std::fs::create_dir_all(root.join("w")).unwrap();
    let np = |dir: &std::path::Path| NewProject {
        name: "x".into(),
        dir: dir.display().to_string(),
        ..Default::default()
    };
    assert!(check_local_dir(&np(base), None, Some(&root)).is_ok());
    assert!(check_local_dir(&np(&base.join("none")), None, None).is_err());
    assert!(check_local_dir_place(&np(&base.join("none")), None, None).is_ok());
    assert!(check_local_dir_place(&np(&base.join("a/b")), None, None).is_err());
    assert!(
        check_local_dir(&np(base), Some(base), None).is_err(),
        "ホームそのもの"
    );
    assert!(check_local_dir(&np(&root.join("w")), None, Some(&root)).is_err());
    assert!(check_local_dir_place(&np(&root.join("new")), None, Some(&root)).is_err());
    // リモートは確かめない
    let mut r = np(&base.join("none"));
    r.host = Some("dev".into());
    assert!(check_local_dir(&r, None, None).is_ok());
}

/// 終わった Epic（完了・失敗・中止）の Epic Agent あての入力は送信待ちに入れず、記録にだけ残す
/// （docs/ccc2-finished-epic-input.md）。動いている・待機中の Epic と Main session あては今どおり入る
#[test]
fn enqueue_skips_finished_epics() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&epic("a")).unwrap();
    assert!(b.enqueue(&e.agent_name(), "待機中").unwrap() > 0);
    b.set_epic_state(e.id, EpicState::Running).unwrap();
    assert!(b.enqueue(&e.agent_name(), "実行中").unwrap() > 0);
    for st in [EpicState::Done, EpicState::Failed, EpicState::Cancelled] {
        b.set_epic_state(e.id, st).unwrap();
        assert_eq!(b.enqueue(&e.agent_name(), "終わった後").unwrap(), 0);
        assert_eq!(b.enqueue_human(&e.agent_name(), "終わった後").unwrap(), 0);
        let m = b.messages_for_epic(e.id).unwrap().pop().unwrap();
        assert!(
            m.body.contains("送信待ちに入れませんでした") && m.body.contains(st.label()),
            "{}",
            m.body
        );
        assert_eq!(m.notify_main, 0, "Main は起こさない");
    }
    assert_eq!(b.pending_outbox().unwrap().len(), 2, "前に入れた 2 件だけ");
    assert!(b.enqueue("main", "Main あて").unwrap() > 0);
}

/// 終わった Epic・もう無い Epic あての送信待ちは片付けで捨て、Epic のやり取りに記録する。
/// 開き直して待機に戻った Epic あて（開き直しの知らせ）と、Main session あては残す
#[test]
fn outbox_drop_finished_keeps_only_deliverable_inputs() {
    let b = Board::open_in_memory().unwrap();
    let done = b.create_epic(&epic("完了")).unwrap();
    let cancelled = b.create_epic(&epic("中止")).unwrap();
    let running = b.create_epic(&epic("実行中")).unwrap();
    let reopened = b.create_epic(&epic("開き直し")).unwrap();
    for e in [&done, &cancelled, &running, &reopened] {
        b.set_epic_state(e.id, EpicState::Running).unwrap();
        b.enqueue(&e.agent_name(), "前に送った指示").unwrap();
    }
    b.enqueue("main", "Main あて").unwrap();
    b.enqueue("epic-999", "もう無い Epic あて").unwrap();
    // 起動に失敗した Epic のように、Epic Agent の名前が無いまま中止したものも捨てる
    b.set_epic_state(done.id, EpicState::Done).unwrap();
    b.set_epic_state(cancelled.id, EpicState::Cancelled)
        .unwrap();
    b.set_epic_state(reopened.id, EpicState::Done).unwrap();
    b.reopen_epic_by(reopened.id, "human", "続き").unwrap();

    assert_eq!(b.outbox_drop_finished().unwrap(), 3);
    let left: Vec<String> = b
        .pending_outbox()
        .unwrap()
        .into_iter()
        .map(|i| i.target)
        .collect();
    assert_eq!(
        left,
        [
            running.agent_name(),
            reopened.agent_name(),
            "main".into(),
            reopened.agent_name()
        ]
    );
    let m = b.messages_for_epic(done.id).unwrap().pop().unwrap();
    assert!(
        m.body.contains("完了のため")
            && m.body.contains("1 件を捨てました")
            && m.body.contains("「前に送った指示」"),
        "{}",
        m.body
    );
    assert_eq!(m.notify_main, 0);
    assert!(
        b.messages_for_epic(cancelled.id)
            .unwrap()
            .pop()
            .unwrap()
            .body
            .contains("中止のため")
    );
    // 2 回目は何も捨てない（記録も増えない）
    let n = b.messages_for_epic(done.id).unwrap().len();
    assert_eq!(b.outbox_drop_finished().unwrap(), 0);
    assert_eq!(b.messages_for_epic(done.id).unwrap().len(), n);
}

/// 終わった Epic に送ろうとしたときの文: 開き直し・やり直しができるかを添える
#[test]
fn finished_epic_text_tells_how_to_continue() {
    let b = Board::open_in_memory().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let e = b.create_epic(&epic("a")).unwrap();
    b.set_epic_workdir(
        e.id,
        &wt.path().display().to_string(),
        Some("ccc/x/epic-1"),
        Some("base"),
    )
    .unwrap();
    b.set_epic_state(e.id, EpicState::Done).unwrap();
    let t = crate::finished_epic_text(&b.get_epic(e.id).unwrap());
    assert!(t.contains("は完了で") && t.contains("開き直して"), "{t}");
    b.set_epic_state(e.id, EpicState::Failed).unwrap();
    let t = crate::finished_epic_text(&b.get_epic(e.id).unwrap());
    assert!(t.contains("は失敗で") && t.contains("やり直して"), "{t}");
    b.set_epic_state(e.id, EpicState::Cancelled).unwrap();
    b.set_branch_removed(e.id, "abc123").unwrap();
    let t = crate::finished_epic_text(&b.get_epic(e.id).unwrap());
    assert!(
        t.contains("は中止で") && t.contains("やり直せません") && t.contains("新しい Epic"),
        "{t}"
    );
    b.set_epic_state(e.id, EpicState::Done).unwrap();
    let t = crate::finished_epic_text(&b.get_epic(e.id).unwrap());
    assert!(t.contains("開き直せません"), "{t}");
}

/// 版 31（自動で起こし直した回数の列が無い）の DB の Epic も、移行した後に読める（回数は 0）
#[test]
fn v31_epic_reads_with_zero_auto_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let id = {
        let c = rusqlite::Connection::open(&path).unwrap();
        let steps = crate::schema::LAYOUT.steps;
        crate::migrate::Layout {
            // 版 32（auto_resumed）と、その後の版を除く
            steps: &steps[..(31 - crate::schema::LAYOUT.base_version) as usize],
            ..crate::schema::LAYOUT
        }
        .apply(&c)
        .unwrap();
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 31);
        c.execute_batch(
            "INSERT INTO epics (title, goal, state, priority, cwd, created_by, created_at, updated_at)
             VALUES ('古い Epic', 'g', 'running', 'normal', '/', 'main', 0, 0);",
        )
        .unwrap();
        c.last_insert_rowid()
    };
    let b = Board::open(&path).unwrap();
    assert_eq!(b.get_epic(id).unwrap().auto_resumed, 0);
}

/// 自動で起こし直した回数は、人間（Main）がやり直し・開き直しをすると 0 に戻る（改めて 1 回まで起こし直せる）
#[test]
fn retry_and_reopen_reset_the_auto_resume_count() {
    let dir = tempfile::tempdir().unwrap();
    let b = Board::open_in_memory().unwrap();
    let e = b
        .create_epic(&NewEpic {
            cwd: dir.path().display().to_string(),
            ..NewEpic::new("e", "g")
        })
        .unwrap();
    let stop_once = || {
        b.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
        b.set_epic_state(e.id, EpicState::Running).unwrap();
        let x = b.auto_resume_epic(e.id, "テスト").unwrap();
        assert_eq!(x.auto_resumed, 1);
        // 上限に達したので、次は起こし直さない
        b.set_epic_state(e.id, EpicState::Running).unwrap();
        assert!(b.auto_resume_epic(e.id, "テスト").is_err());
    };

    // やり直し（失敗から）
    stop_once();
    b.set_epic_state(e.id, EpicState::Failed).unwrap();
    let x = b.retry_epic_by(e.id, "main", "").unwrap();
    assert_eq!(x.auto_resumed, 0);
    assert_eq!(x.state, EpicState::Pending);

    // 開き直し（完了から）
    stop_once();
    b.set_epic_state(e.id, EpicState::Done).unwrap();
    let x = b.reopen_epic_by(e.id, "main", "").unwrap();
    assert_eq!(x.auto_resumed, 0);
    // 0 に戻ったので、また 1 回起こし直せる
    b.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
    b.set_epic_state(e.id, EpicState::Running).unwrap();
    assert_eq!(b.auto_resume_epic(e.id, "テスト").unwrap().auto_resumed, 1);
}

/// 確認待ちの Epic を作業に戻す: Epic Agent がいれば実行中、いなければ待機。確認待ちでなければ変えない
#[test]
fn resume_reported_depends_on_whether_the_agent_is_there() {
    let b = Board::open_in_memory().unwrap();
    let e = b.create_epic(&NewEpic::new("e", "g")).unwrap();
    b.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
    b.set_epic_state(e.id, EpicState::Reported).unwrap();
    b.resume_reported(e.id).unwrap();
    assert_eq!(b.get_epic(e.id).unwrap().state, EpicState::Running);
    b.resume_reported(e.id).unwrap();
    assert_eq!(b.get_epic(e.id).unwrap().state, EpicState::Running);

    b.set_epic_agent(e.id, None).unwrap();
    b.set_epic_state(e.id, EpicState::Reported).unwrap();
    b.resume_reported(e.id).unwrap();
    assert_eq!(b.get_epic(e.id).unwrap().state, EpicState::Pending);
}
