use super::epics::kept_notice;
use super::notify::{compose_notification, reference_label};
use super::*;

/// 間隔が経つまでは false で、前の回の時刻を変えない。経てば true で、今を前の回にする
#[test]
fn due_runs_once_per_interval() {
    let mut last = None;
    assert!(due(&mut last, Duration::from_secs(60)));
    let first = last.unwrap();
    assert!(!due(&mut last, Duration::from_secs(60)));
    assert_eq!(last, Some(first));
    let old = Instant::now() - Duration::from_secs(61);
    let mut last = Some(old);
    assert!(due(&mut last, Duration::from_secs(60)));
    assert!(last.unwrap() > old);
}

/// 手動の Epic は max_workers に数えず、待たせずに起動する。普通の Epic は空きの分だけ優先度の順に
#[test]
fn manual_epics_start_at_once_outside_max_workers() {
    let board = Board::open_in_memory().unwrap();
    let p = board
        .create_project(&NewProject {
            name: "web".into(),
            host: None,
            dir: "/src/web".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
        })
        .unwrap();
    let running = board.create_epic(&NewEpic::new("動いている", "g")).unwrap();
    board
        .set_epic_state(running.id, EpicState::Running)
        .unwrap();
    let low = board
        .create_epic(&NewEpic {
            priority: Priority::Low,
            ..NewEpic::new("低い", "g")
        })
        .unwrap();
    let high = board
        .create_epic(&NewEpic {
            priority: Priority::High,
            ..NewEpic::new("高い", "g")
        })
        .unwrap();
    let manual = board.create_manual_epic(p.id).unwrap();
    // 手動の Epic が動いていても、普通の Epic の空きは減らない
    let manual_running = board.create_manual_epic(p.id).unwrap();
    board
        .set_epic_state(manual_running.id, EpicState::Running)
        .unwrap();
    let ids = |v: &[Epic]| v.iter().map(|e| e.id).collect::<Vec<_>>();
    let all = board.list_epics().unwrap();
    // max_workers 2: 普通の Epic が 1 つ動いているので、空きは 1 つ（高いほう）。手動の Epic は先に、数えずに
    let (_, start) = start_order(board.ready_epics().unwrap(), &all, 2);
    assert_eq!(ids(&start), [manual.id, high.id]);
    // 空きが無くても、手動の Epic は起動する
    let (_, start) = start_order(board.ready_epics().unwrap(), &all, 1);
    assert_eq!(ids(&start), [manual.id]);
    let _ = low;
}

/// 画面で決まりごとを変えると、起動中の Main session に [ccc] の知らせ（最新の一覧）が届く。
/// Main が自分で変えた分は知らせない
#[test]
fn rule_changes_are_told_to_the_main_session() {
    let board = Board::open_in_memory().unwrap();
    let common = CommonRules::open_in_memory().unwrap();
    let c = common.list().unwrap();
    // 起動のときの基準
    let (seen, sent) = check_rules(&board, &c, None);
    assert!(!sent && seen.is_some());
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(!sent);
    // 人間が画面でアカウントの決まりごとを足した
    board.add_rule("target/ は片付けてよい").unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let out = board.pending_outbox().unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].target, launch::MAIN);
    assert!(out[0].text.starts_with("[ccc] "), "{}", out[0].text);
    assert!(out[0].text.contains("- [a1] target/ は片付けてよい"));
    // 人間が画面で共通の決まりごとを変えた
    common.add("共通の新しい約束").unwrap();
    let c = common.list().unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    assert!(
        board.pending_outbox().unwrap()[1]
            .text
            .contains("共通の新しい約束")
    );
    // Main が MCP で変えた（指紋を残す）分は知らせない
    board.add_rule("Main が承諾を得て足した").unwrap();
    let fp = memory::rules_fingerprint(&c, &board.list_rules().unwrap());
    board
        .set_meta(memory::RULES_ACK_KEY, &fp.to_string())
        .unwrap();
    let (_, sent) = check_rules(&board, &c, seen);
    assert!(!sent);
    assert_eq!(board.pending_outbox().unwrap().len(), 2);
}

#[test]
fn usage_is_recorded_for_main_and_epic_agents_only() {
    assert_eq!(Orchestrator::usage_owner(launch::MAIN), Some(None));
    assert_eq!(Orchestrator::usage_owner("epic-12"), Some(Some(12)));
    assert_eq!(Orchestrator::usage_owner(launch::LOGIN), None);
    assert_eq!(Orchestrator::usage_owner("epic-x"), None);
}

#[test]
fn kept_notice_separates_cleanable_and_suggests_adding() {
    let b = Board::open_in_memory().unwrap();
    let p = b
        .create_project(&NewProject {
            name: "ccc".into(),
            dir: "/tmp".into(),
            ..Default::default()
        })
        .unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("x", "g")
        })
        .unwrap();
    let s = kept_notice(
        &t,
        Some(&p),
        &["data/".to_string()],
        &["target/".to_string()],
    );
    // 当たらないものと当たるものを分けて示す
    assert!(s.contains("1 件残っています: data/"), "{s}");
    assert!(s.contains("当たるものが 1 件あります: target/"), "{s}");
    // 再生成できるものなら、今度から自動で片付けるか人間に提案し、承諾されたら足すよう促す
    assert!(
        s.contains("自動で片付けますか") && s.contains("承諾なしに足さない"),
        "{s}"
    );
    assert!(s.contains("project_cleanup") && s.contains("worktree_cleanup"));
}

#[test]
fn notification_lists_each_message() {
    let b = Board::open_in_memory().unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("調査", "g")
        })
        .unwrap();
    let mk = |kind, body: &str, r: Option<&str>| {
        b.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind,
            author: "x".into(),
            body: body.into(),
            reference: r.map(str::to_string),
            notify_main: true,
        })
        .unwrap()
    };
    let a = mk(MessageKind::Report, "できた", None);
    let q = mk(MessageKind::Question, "なぜ?", Some("epic:1"));
    let text = compose_notification(&b, &[a, q.clone()]);
    assert!(text.starts_with("[ccc] Task Board からの知らせ（2 件）"));
    assert!(
        text.contains("Epic #1「調査」の完了の報告: できた → 成果を確認し、よければ epic_close")
    );
    assert!(text.contains(&format!("answer({}", q.id)));
}

#[test]
fn notification_names_the_project_and_the_question_target() {
    let b = Board::open_in_memory().unwrap();
    let p = b
        .create_project(&NewProject {
            name: "web".into(),
            host: None,
            dir: "/w".into(),
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
        })
        .unwrap();
    let t = b
        .create_epic(&NewEpic {
            project_id: Some(p.id),
            ..NewEpic::new("直す", "g")
        })
        .unwrap();
    let mk = |kind, body: &str, r: Option<String>| {
        b.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind,
            author: "x".into(),
            body: body.into(),
            reference: r,
            notify_main: true,
        })
        .unwrap()
    };
    let done = mk(MessageKind::Report, "長い\n報告", None);
    let q1 = mk(MessageKind::Question, "?", Some(format!("epic:{}", t.id)));
    let q2 = mk(
        MessageKind::Question,
        "?",
        Some(format!("project:{}", p.id)),
    );
    let text = compose_notification(&b, &[done, q1, q2]);
    assert!(
        text.contains("web の Epic #1「直す」の完了の報告: 長い 報告"),
        "{text}"
    );
    assert!(text.contains("対象 web の epic:1"), "{text}");
    assert!(text.contains("対象 Project web（/w）"), "{text}");
    // 知らない対象はそのまま、対象なしは「全体」
    assert_eq!(reference_label(&b, Some("bundle:9")), "bundle:9");
    assert_eq!(reference_label(&b, None), "全体");
}

#[test]
fn trust_prompt_detection() {
    assert!(is_trust_prompt(
        " Quick safety check: Is this a project you created or one you trust this folder\n ❯ No, exit\n   Yes, I trust this folder"
    ));
    assert!(!is_trust_prompt("hello"));
}

#[test]
fn open_board_returns_an_error_instead_of_panicking() {
    let t = tempfile::tempdir().unwrap();
    // アカウントの場所がファイルで、board.db を作れない
    let file = t.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    let e = open_board(&Paths { dir: file }).err().unwrap();
    assert!(
        e.starts_with("Task Board（") && e.contains("を開けません"),
        "{e}"
    );
}
