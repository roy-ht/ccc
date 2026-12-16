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
            instructions: String::new(),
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
    assert!(
        out[0]
            .text
            .contains("- a1 を足しました: target/ は片付けてよい"),
        "{}",
        out[0].text
    );
    // 人間が画面で共通の決まりごとを変えた（前の知らせはまだ届いていないので、全部の一覧に戻る）
    common.add("共通の新しい約束", RuleTarget::Main).unwrap();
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

/// 渡す先ごとの知らせ: Main への知らせには Main・両方のものを渡す先つきで出し、Epic Agent にだけ渡すものは番号だけ。
/// Epic Agent にだけ渡すものの本文を直しても Main には知らせず、動いている Epic Agent に知らせる
#[test]
fn rule_notices_follow_the_target() {
    let board = Board::open_in_memory().unwrap();
    let common = CommonRules::open_in_memory().unwrap();
    for r in common.list().unwrap() {
        common.remove(r.id).unwrap();
    }
    let main = common.add("Main の約束", RuleTarget::Main).unwrap();
    let both = common.add("両方の約束", RuleTarget::Both).unwrap();
    let c = common.list().unwrap();
    let agents = vec!["epic-3".to_string(), "epic-5".to_string()];
    let (seen, _) = check_rules(&board, &c, None);
    let (eseen, told) = check_epic_rules(&board, &c, None, &agents);
    assert!(told.is_empty(), "起動のときは基準にするだけ");

    // Epic Agent にだけ渡すものを足した: Main にも Epic Agent にも知らせる
    let epic = common.add("/tmp を使わない", RuleTarget::Epic).unwrap();
    let c = common.list().unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let (eseen, told) = check_epic_rules(&board, &c, eseen, &agents);
    assert_eq!(told, agents);
    let out = board.pending_outbox().unwrap();
    let to_main = &out[0].text;
    assert_eq!(out[0].target, launch::MAIN);
    // 差分だけ: 変わっていない Main・両方のものは出さない
    assert!(
        !to_main.contains("Main の約束") && !to_main.contains("両方の約束"),
        "{to_main}"
    );
    assert!(
        !to_main.contains("/tmp を使わない"),
        "本文は Main に出さない: {to_main}"
    );
    assert!(
        to_main.contains(&format!(
            "- c{} を足しました（Epic Agent にだけ渡すもの。あなたへの約束ではありません",
            epic.id
        )),
        "{to_main}"
    );
    let to_epic = &out[1].text;
    assert_eq!(out[1].target, "epic-3");
    assert!(to_epic.starts_with("[ccc] "), "{to_epic}");
    assert!(
        to_epic.contains(&format!("- c{} を足しました: /tmp を使わない", epic.id)),
        "{to_epic}"
    );
    assert!(
        !to_epic.contains("両方の約束") && !to_epic.contains("Main の約束"),
        "{to_epic}"
    );
    let _ = (main.id, both.id);
    // 届いたことにする（次は差分で知らせる）
    for o in &out {
        board.outbox_sent(o.id).unwrap();
    }

    // Epic Agent にだけ渡すものの本文を直した: Main には知らせない
    common.edit(epic.id, "/tmp の下を使わない").unwrap();
    let c = common.list().unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(!sent);
    let (eseen, told) = check_epic_rules(&board, &c, eseen, &agents[..1]);
    assert_eq!(told, ["epic-3"]);
    let last = board.pending_outbox().unwrap().pop().unwrap();
    assert!(
        last.text
            .contains(&format!("- c{} を直しました: /tmp の下を使わない", epic.id)),
        "{}",
        last.text
    );
    // Main にだけ渡すものを直した: Epic Agent には知らせない
    common.edit(main.id, "Main の約束（直した）").unwrap();
    let c = common.list().unwrap();
    let (_, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let (_, told) = check_epic_rules(&board, &c, eseen, &agents);
    assert!(told.is_empty());
}

/// 決まりごとの変更は差分（直した・足した・消した）で知らせる。前の知らせが届いていない（差分が重なる）ときは全部の一覧に戻る
#[test]
fn rule_changes_are_told_as_differences() {
    let board = Board::open_in_memory().unwrap();
    let common = CommonRules::open_in_memory().unwrap();
    for r in common.list().unwrap() {
        common.remove(r.id).unwrap();
    }
    let c1 = common.add("共通の約束", RuleTarget::Main).unwrap();
    let c2 = common.add("消す約束", RuleTarget::Both).unwrap();
    let c = common.list().unwrap();
    let a1 = board.add_rule("前からある約束").unwrap();
    // 起動のときに渡した一覧を基準にする
    let seen = Some(RulesSeen::launched(&c, &board.list_rules().unwrap()));
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(!sent);

    // 直す・足す・消すを一度に
    common.edit(c1.id, "共通の約束（直した）\n続き").unwrap();
    common.remove(c2.id).unwrap();
    let a2 = board.add_rule("足した約束").unwrap();
    let c = common.list().unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let out = board.pending_outbox().unwrap();
    assert_eq!(out.len(), 1);
    let text = &out[0].text;
    assert!(text.starts_with("[ccc] "), "{text}");
    assert!(text.contains("変わったものだけ"), "{text}");
    assert!(
        text.contains(&format!(
            "- c{} を直しました（渡す先: Main）: 共通の約束（直した）\n  続き",
            c1.id
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("- a{} を足しました: 足した約束", a2.id)),
        "{text}"
    );
    assert!(
        text.contains(&format!("- c{} を消しました", c2.id)),
        "{text}"
    );
    assert!(
        !text.contains("前からある約束"),
        "変わっていないものは出さない: {text}"
    );
    board.outbox_sent(out[0].id).unwrap();

    // 届いた後の変更も差分（前に知らせた一覧と比べる）
    board.remove_rule(a1.id).unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let out = board.pending_outbox().unwrap();
    assert!(
        out[0].text.contains(&format!("- a{} を消しました", a1.id))
            && !out[0].text.contains("足した約束"),
        "{}",
        out[0].text
    );

    // 前の知らせがまだ届いていない（Main が止まっているなど）うちにまた変わったら、全部の一覧に戻る
    board.edit_rule(a2.id, "足した約束（直した）").unwrap();
    let (seen, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let out = board.pending_outbox().unwrap();
    assert_eq!(out.len(), 2);
    let full = &out[1].text;
    assert!(!full.contains("変わったものだけ"), "{full}");
    assert!(
        full.contains(&format!("- [a{}] 足した約束（直した）", a2.id))
            && full.contains(&format!("[c{}]（渡す先: Main）共通の約束", c1.id)),
        "{full}"
    );
    // 人間が取り消した知らせも届いていないので、次は全部の一覧
    for o in &out {
        board.outbox_cancel(o.id).unwrap();
    }
    board.add_rule("もう 1 つ").unwrap();
    let (_, sent) = check_rules(&board, &c, seen);
    assert!(sent);
    let last = board.pending_outbox().unwrap().pop().unwrap();
    assert!(
        last.text.contains("次の一覧に従ってください"),
        "{}",
        last.text
    );
}

/// Epic Agent への決まりごとの知らせも差分。その Epic Agent への前の知らせが届いていなければ全部の一覧
#[test]
fn epic_rule_changes_fall_back_to_the_whole_list_when_missed() {
    let board = Board::open_in_memory().unwrap();
    let common = CommonRules::open_in_memory().unwrap();
    for r in common.list().unwrap() {
        common.remove(r.id).unwrap();
    }
    let keep = common.add("前からある約束", RuleTarget::Epic).unwrap();
    let agents = vec!["epic-3".to_string(), "epic-5".to_string()];
    let (seen, _) = check_epic_rules(&board, &common.list().unwrap(), None, &agents);
    let added = common.add("/tmp を使わない", RuleTarget::Both).unwrap();
    let (seen, told) = check_epic_rules(&board, &common.list().unwrap(), seen, &agents);
    assert_eq!(told, agents);
    let out = board.pending_outbox().unwrap();
    assert!(
        out[0]
            .text
            .contains(&format!("- c{} を足しました: /tmp を使わない", added.id))
            && !out[0].text.contains("前からある約束"),
        "{}",
        out[0].text
    );
    // epic-3 には届いた、epic-5 にはまだ
    board.outbox_sent(out[0].id).unwrap();
    common.remove(keep.id).unwrap();
    let (_, told) = check_epic_rules(&board, &common.list().unwrap(), seen, &agents);
    assert_eq!(told, agents);
    let out = board.pending_outbox().unwrap();
    let to3 = &out.iter().find(|o| o.target == "epic-3").unwrap().text;
    assert!(
        to3.contains(&format!("- c{} を消しました", keep.id)),
        "{to3}"
    );
    let to5 = &out
        .iter()
        .rev()
        .find(|o| o.target == "epic-5")
        .unwrap()
        .text;
    assert!(
        to5.contains(&format!("- [c{}] /tmp を使わない", added.id))
            && to5.contains("次の一覧に従ってください"),
        "{to5}"
    );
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
        text.contains("- Epic #1「調査」の完了の報告（完了条件 0/0・Task 0/0 済み）→ epic_get(1, view=review) で確かめて、よければ epic_close で閉じてください"),
        "{text}"
    );
    assert!(
        !text.contains("できた"),
        "完了の報告の本文は入れない: {text}"
    );
    assert!(text.contains(&format!("answer({}", q.id)));
}

/// ccc2 が書いたマージの結果（種類は report・対象は change:N）は、完了の報告ではなく本文を入れて知らせる。
/// Epic Agent の完了の報告は今までどおり本文を入れない
#[test]
fn merge_results_are_not_mistaken_for_completion_reports() {
    let b = Board::open_in_memory().unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("調査", "g")
        })
        .unwrap();
    let mk = |author: &str, body: &str, r: Option<&str>| {
        b.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Report,
            author: author.into(),
            body: body.into(),
            reference: r.map(str::to_string),
            notify_main: true,
        })
        .unwrap()
    };
    let merged = mk(
        "ccc",
        "Change #7「調査」を feat/x にマージしました（0123456789）。マージの前のテストは通りました",
        Some("change:7"),
    );
    let report = mk("epic-1", "できた", None);
    let text = compose_notification(&b, &[merged, report]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[1],
        format!(
            "- Epic #{}「調査」の成果のマージ: Change #7「調査」を feat/x にマージしました（0123456789）。マージの前のテストは通りました",
            t.id
        )
    );
    assert!(lines[2].contains("の完了の報告"), "{text}");
    assert!(!lines[2].contains("できた"), "{text}");
}

/// 完了の報告: 本文は入れず、Epic の番号・次の操作・完了条件と Task の済んだ数（overview と同じ数え方）だけ
#[test]
fn report_notification_counts_criteria_and_tasks() {
    let b = Board::open_in_memory().unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            criteria: vec!["テストが通る".into(), "文書がある".into(), "速い".into()],
            ..NewEpic::new("直す", "g")
        })
        .unwrap();
    for title in ["前半", "後半"] {
        b.add_task_with(
            t.id,
            &NewTask {
                title: title.into(),
                detail: String::new(),
                goal: "g".into(),
                covers: vec![],
                created_by: "x".into(),
            },
        )
        .unwrap();
    }
    b.update_task(
        t.id,
        1,
        &TaskUpdate {
            state: Some(TaskState::Dropped),
            ..Default::default()
        },
    )
    .unwrap();
    let r = |seq, met| CriterionResult {
        seq,
        met,
        note: "根拠".into(),
    };
    b.report_criteria(t.id, &[r(1, true), r(2, true), r(3, false)])
        .unwrap();
    let m = b
        .add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Report,
            author: "x".into(),
            body: "長い報告の本文".repeat(100),
            reference: None,
            notify_main: true,
        })
        .unwrap();
    let text = compose_notification(&b, &[m]);
    let line = text.lines().nth(1).unwrap();
    assert_eq!(
        line,
        format!(
            "- Epic #{id}「直す」の完了の報告（完了条件 2/3・Task 1/2 済み）→ epic_get({id}, view=review) で確かめて、よければ epic_close で閉じてください",
            id = t.id
        )
    );
}

/// 相談・人間からの質問・レビュー依頼は本文を切らずに全文（改行は 1 行に）。
/// 2,000 文字を超えるときだけ切って、全文の場所（epic_get のやり取り msg #id）を案内する
#[test]
fn asks_questions_and_reviews_carry_the_whole_body() {
    let b = Board::open_in_memory().unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("調査", "g")
        })
        .unwrap();
    let mk = |kind, body: String| {
        b.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind,
            author: "x".into(),
            body,
            reference: None,
            notify_main: true,
        })
        .unwrap()
    };
    // 300 文字を超えても、2,000 文字までは切らない
    let long = format!("{}\n最後の問い", "あ".repeat(1500));
    let ask = mk(MessageKind::Ask, long.clone());
    let question = mk(MessageKind::Question, long.clone());
    let review = mk(MessageKind::Review, long.clone());
    let text = compose_notification(&b, &[ask.clone(), question, review]);
    let flat = long.replace('\n', " ");
    assert_eq!(text.matches(flat.as_str()).count(), 3, "{text}");
    assert!(!text.contains("長いので切りました"), "{text}");
    assert!(text.contains(&format!("answer({}, …)", ask.id)), "{text}");
    assert!(text.contains("review_resolve"), "{text}");

    // 2,000 文字を超える相談は切って案内する
    let huge = mk(MessageKind::Ask, "い".repeat(2500));
    let text = compose_notification(&b, std::slice::from_ref(&huge));
    assert!(text.contains(&"い".repeat(2000)), "{text}");
    assert!(!text.contains(&"い".repeat(2001)), "{text}");
    assert!(
        text.contains(&format!(
            "…（長いので切りました。全文は epic_get({}) のやり取り msg #{} で）",
            t.id, huge.id
        )),
        "{text}"
    );
    assert!(text.contains(&format!("answer({}, …)", huge.id)), "{text}");

    // 失敗・要判断などは今までどおり 300 文字で切る
    let fail = mk(MessageKind::Failure, "う".repeat(500));
    let text = compose_notification(&b, &[fail]);
    assert!(text.contains(&format!("{}…", "う".repeat(300))), "{text}");
    assert!(!text.contains(&"う".repeat(301)), "{text}");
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
            instructions: String::new(),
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
        text.contains("- web の Epic #1「直す」の完了の報告（"),
        "{text}"
    );
    assert!(text.contains("対象 web の epic:1"), "{text}");
    assert!(text.contains("対象 Project web（/w）"), "{text}");
    // 知らない対象はそのまま、対象なしは「全体」
    assert_eq!(reference_label(&b, Some("bundle:9")), "bundle:9");
    assert_eq!(reference_label(&b, None), "全体");
}

/// Change を積んだ記録（ccc2 が残し、Main session に知らせる）は「そのほか」の 1 行で読める
#[test]
fn change_stacked_notice_reads_as_one_line() {
    let b = Board::open_in_memory().unwrap();
    let t = b
        .create_epic(&NewEpic {
            cwd: "/tmp".into(),
            ..NewEpic::new("直す", "g")
        })
        .unwrap();
    let body = format!(
        "Epic #{id} の成果を Change #7（2 コミット）として積みました。bundle_propose(epic_ids=[{id}]) で PR にできます",
        id = t.id
    );
    let m = b
        .add_message(
            &ccc_msg(Some(t.id), MessageKind::System, body.clone())
                .reference("change:7".into())
                .notify(true),
        )
        .unwrap();
    let text = compose_notification(&b, &[m]);
    assert_eq!(text.lines().nth(1).unwrap(), format!("- {body}"));
}

#[test]
fn trust_prompt_detection() {
    assert!(is_trust_prompt(
        " Quick safety check: Is this a project you created or one you trust this folder\n ❯ No, exit\n   Yes, I trust this folder"
    ));
    assert!(!is_trust_prompt("hello"));
}

/// 起動の直後の確認（--add-dir の信頼）・そのほかの確認の画面を見分ける。作業ディレクトリの信頼は ccc2 が答える
#[test]
fn screen_prompts_are_recognized() {
    // Claude Code 2.1.326 の --add-dir の確認（端末から読んだ画面の文字）
    let add_dir = "\
 ────────────────────────────────────────
 Adding a new directory:

 /Users/me/src/oute/experiments

 This directory is part of the repository at /Users/me/src/oute . Trusting it trusts that whole repository, including its other worktrees and
 subdirectories.

 This session hasn't worked here before. Is this a directory you created or one you trust?

 ❯ No, exit
   Yes, add it

 Enter to confirm · Esc to cancel
";
    assert_eq!(
        screen_prompt(add_dir),
        Some(ScreenPrompt::Waiting(
            "足すディレクトリ（--add-dir）を信頼するかの確認: /Users/me/src/oute/experiments"
                .into()
        ))
    );
    // 枠で囲まれた確認でも、中身の行を読む
    let boxed = "╭─────╮\n│ Adding a new directory: │\n│ │\n│ /x/y │\n│ ❯ No, exit │\n│ Yes, add it │\n╰─────╯";
    assert_eq!(
        screen_prompt(boxed),
        Some(ScreenPrompt::Waiting(
            "足すディレクトリ（--add-dir）を信頼するかの確認: /x/y".into()
        ))
    );
    // そのほかの、入力を待つ確認
    assert!(matches!(
        screen_prompt("Some new dialog\n ❯ Yes\n   No\n Enter to confirm · Esc to cancel"),
        Some(ScreenPrompt::Waiting(_))
    ));
    // 作業ディレクトリの信頼は、今までどおり ccc2 が答える
    assert_eq!(
        screen_prompt(
            " Is this a project you created or one you trust this folder\n ❯ No, exit\n   Yes, I trust this folder"
        ),
        Some(ScreenPrompt::Trust)
    );
    // ふだんの入力欄・作業中の画面は確認ではない
    assert_eq!(
        screen_prompt("> \n ⏵⏵ auto mode on (shift+tab to cycle)"),
        None
    );
    assert_eq!(screen_prompt("✻ Working… (esc to interrupt)"), None);
}

/// 画面の確認で止まった Epic Agent は、権限の確認と同じく、Epic を要判断にし、人間に知らせ、
/// Main の会話の欄に出す印を付けてやり取りに残す（Main session は起こさない）。確認が消えたら実行中に戻す
#[test]
fn screen_prompt_on_epic_agent_is_shown_without_waking_main() {
    use super::alerts::Alerter;
    use super::runtime::epic_status;
    let board = Board::open_in_memory().unwrap();
    let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let al = Alerter {
        board: &board,
        account_id: "acct",
        account_label: "acct",
        hide_titles: false,
    };
    let mut blocked = HashSet::new();
    let status = Status {
        state: "blocked".into(),
        kind: Some(SCREEN_PROMPT_KIND.into()),
        msg: Some("足すディレクトリ（--add-dir）を信頼するかの確認: /x/y".into()),
        app: None,
    };
    epic_status(&board, &al, &mut blocked, e.id, Some(&status)).unwrap();
    assert_eq!(
        board.get_epic(e.id).unwrap().state,
        EpicState::NeedsDecision
    );
    let msgs = board.messages_for_epic(e.id).unwrap();
    let m = msgs
        .iter()
        .find(|m| m.kind == MessageKind::Decision)
        .expect("要判断のやり取り");
    assert_eq!(m.notify_main, 0, "Main session は起こさない");
    assert!(board.pending_main_notifications().unwrap().is_empty());
    assert_eq!(
        m.reference.as_deref(),
        Some(format!("prompt:{}", e.id).as_str()),
        "Main の会話の欄に出す印"
    );
    assert!(
        m.body.contains("Claude Code の確認の画面で止まっています") && m.body.contains("/x/y"),
        "{}",
        m.body
    );
    let open = board.notifications_open().unwrap();
    assert!(
        open.iter()
            .any(|n| n.event == NotifyEvent::Permission && n.epic_id == Some(e.id)),
        "人間への通知"
    );
    // 同じ確認を見つけ直しても、重ねて知らせない
    epic_status(&board, &al, &mut blocked, e.id, Some(&status)).unwrap();
    assert_eq!(
        board
            .messages_for_epic(e.id)
            .unwrap()
            .iter()
            .filter(|m| m.kind == MessageKind::Decision)
            .count(),
        1
    );
    // 確認が消えたら（元の状態が無い＝起動の直後）、実行中に戻す
    epic_status(&board, &al, &mut blocked, e.id, None).unwrap();
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
}

/// 権限の確認・質問で止まった Epic Agent は、Main の会話の欄に出す印（参照 `prompt:<Epic>`）を付けて
/// やり取りに残し、Main session は起こさない（notify_main = 0）
#[test]
fn permission_and_question_are_shown_in_main_chat_without_waking_main() {
    use super::alerts::Alerter;
    use super::runtime::epic_status;
    for (kind, head) in [
        ("permission", "権限の確認で止まっています"),
        ("question", "質問への答えを待っています"),
    ] {
        let board = Board::open_in_memory().unwrap();
        let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
        board.set_epic_state(e.id, EpicState::Running).unwrap();
        let al = Alerter {
            board: &board,
            account_id: "acct",
            account_label: "acct",
            hide_titles: false,
        };
        let mut blocked = HashSet::new();
        let status = Status {
            state: "blocked".into(),
            kind: Some(kind.into()),
            msg: Some("approve Bash: ls".into()),
            app: None,
        };
        epic_status(&board, &al, &mut blocked, e.id, Some(&status)).unwrap();
        let shown = board.prompt_messages_since(0).unwrap();
        assert_eq!(shown.len(), 1, "{kind}");
        let m = &shown[0];
        assert_eq!(m.epic_id, Some(e.id));
        assert_eq!(m.notify_main, 0, "{kind}: Main session は起こさない");
        assert!(
            m.body.starts_with(head) && m.body.contains("approve Bash: ls"),
            "{}",
            m.body
        );
        assert!(
            board.pending_main_notifications().unwrap().is_empty(),
            "{kind}"
        );
        // 答えて片付いたら実行中に戻る（表示は、止まっていないので答え済みになる）
        let working = Status {
            state: "working".into(),
            kind: None,
            msg: None,
            app: None,
        };
        epic_status(&board, &al, &mut blocked, e.id, Some(&working)).unwrap();
        assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
    }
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

// ---- 人間への通知（alerts.rs） ----------------------------------------------

mod alert_flow {
    use super::super::alerts::Alerter;
    use crate::alerts::MacAlert;
    use crate::config::NotifySettings;
    use ccc2_board::*;

    /// 題名・本文・相談の中身などに入れる、通知の文に出てはいけない言葉
    const SECRET: &str = "ひみつ-XYZ";
    /// Epic の題名（架空）。通知の文に番号とともに入る
    const TITLE: &str = "ログの出し方を直す";

    fn setup() -> (Board, i64) {
        let board = Board::open_in_memory().unwrap();
        let p = board
            .create_project(&NewProject {
                name: "ccc".into(),
                host: None,
                dir: "/src/ccc".into(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
                instructions: String::new(),
            })
            .unwrap();
        let e = board
            .create_epic(&NewEpic {
                project_id: Some(p.id),
                ..NewEpic::new(TITLE, format!("目的 {SECRET}"))
            })
            .unwrap();
        (board, e.id)
    }

    fn al<'a>(board: &'a Board, label: &'a str) -> Alerter<'a> {
        Alerter {
            board,
            account_id: "max_plan",
            account_label: label,
            hide_titles: false,
        }
    }

    fn msg(board: &Board, epic: Option<i64>, kind: MessageKind, reference: Option<String>) {
        board
            .add_message(&NewMessage {
                epic_id: epic,
                kind,
                author: "epic-1".into(),
                body: format!("本文 {SECRET} /Users/x/secret-file.rs"),
                reference,
                notify_main: true,
            })
            .unwrap();
    }

    fn shown(v: &[MacAlert]) -> Vec<String> {
        v.iter()
            .filter_map(|a| match a {
                MacAlert::Show { body, .. } => Some(body.clone()),
                _ => None,
            })
            .collect()
    }

    /// アプリだけを終えている間（オーケストレーターが止まっている間）に、エージェントが MCP で書いた報告・相談は、
    /// 開き直した新しいオーケストレーターが続きから拾う。macOS の通知は 1 つにまとめ、Slack と Main への知らせは 1 件ずつ残る
    /// （docs/ccc2-app-restart.md 2 章）
    #[test]
    fn events_while_the_app_is_closed_come_out_when_reopened() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("board.db");
        let s = NotifySettings::default();
        {
            // 前のアプリ: 使い始めの印を付けて終える
            let board = Board::open(&path).unwrap();
            al(&board, "Claude Max").collect(false);
        }
        // アプリが止まっている間: エージェントの MCP（別のプロセス・別の接続）が書く
        let ids: Vec<i64> = {
            let mcp = Board::open(&path).unwrap();
            (0..5)
                .map(|i| {
                    let e = mcp
                        .create_epic(&NewEpic::new(format!("e{i}"), "g"))
                        .unwrap();
                    mcp.set_epic_state(e.id, EpicState::Reported).unwrap();
                    msg(&mcp, Some(e.id), MessageKind::Report, None);
                    e.id
                })
                .collect()
        };
        // 開き直した新しいアプリ
        let board = Board::open(&path).unwrap();
        let a = al(&board, "Claude Max");
        a.collect(false);
        let mac = a.plan_mac(&s, now_ms());
        assert_eq!(
            shown(&mac),
            ["[Claude Max] 通知が 5 件あります（ccc2 の画面で確かめてください）"]
        );
        assert_eq!(a.plan_slack(&s, true, now_ms()).len(), 5);
        // Main session への知らせも、知らせた印が無いので残っている
        let pending = board.pending_main_notifications().unwrap();
        for id in ids {
            assert!(pending.iter().any(|m| m.epic_id == Some(id)), "#{id}");
        }
    }

    /// 出来事 → 台帳 → macOS・Slack。文はアカウント・Project・番号・状態だけで、重ねて送らない
    #[test]
    fn events_become_short_sentences_once() {
        let (board, id) = setup();
        let a = al(&board, "Claude Max");
        let s = NotifySettings::default();
        a.collect(false); // 使い始め
        board.set_epic_state(id, EpicState::Reported).unwrap();
        msg(&board, Some(id), MessageKind::Report, None);
        a.collect(false);
        let mac = a.plan_mac(&s, now_ms());
        assert_eq!(
            shown(&mac),
            [format!(
                "[Claude Max] ccc の #{id}「{TITLE}」が確認待ちで停止中"
            )]
        );
        let MacAlert::Show { tag, .. } = &mac[0] else {
            panic!()
        };
        assert_eq!(
            crate::alerts::parse_tag(tag),
            Some(("max_plan".into(), "epic".into(), id))
        );
        let slack = a.plan_slack(&s, true, now_ms());
        assert_eq!(
            slack,
            [format!(
                "[Claude Max] ccc の #{id}「{TITLE}」が確認待ちで停止中"
            )]
        );
        // 何度拾っても、同じ出来事は送らない
        a.collect(false);
        a.collect(false);
        assert!(a.plan_mac(&s, now_ms()).is_empty());
        assert!(a.plan_slack(&s, true, now_ms()).is_empty());
        // 完了にすると、確認待ちの通知を消して、完了を知らせる
        board.set_epic_state(id, EpicState::Done).unwrap();
        a.collect(false);
        let mac = a.plan_mac(&s, now_ms());
        assert_eq!(
            shown(&mac),
            [format!("[Claude Max] ccc の #{id}「{TITLE}」が完了")]
        );
        assert!(mac.contains(&MacAlert::Dismiss { tag: tag.clone() }));
        // 文に中身が入っていない
        for n in board.notifications_pending(Dest::Slack).unwrap() {
            assert!(!n.text.contains(SECRET) && !n.text.contains("題名"));
        }
    }

    /// 要判断（相談・レビューの依頼）・Bundle の承認待ちと結果。どれも中身を出さない
    #[test]
    fn decisions_and_bundles_do_not_leak_contents() {
        let (board, id) = setup();
        let a = al(&board, "LLM 基盤");
        let s = NotifySettings::default();
        a.collect(false);
        board.set_epic_state(id, EpicState::NeedsDecision).unwrap();
        msg(&board, Some(id), MessageKind::Ask, None);
        let t = board
            .add_task_with(
                id,
                &NewTask {
                    title: format!("Task {SECRET}"),
                    created_by: "epic-1".into(),
                    ..NewTask::default()
                },
            )
            .unwrap();
        board
            .request_review(&NewReview {
                epic_id: id,
                task_seq: t.seq,
                kind: ReviewKind::Files,
                url: None,
                files: vec!["/tmp/secret-file.rs".into()],
                note: format!("見てほしい {SECRET}"),
                created_by: "epic-1".into(),
                base: None,
                head: None,
                base_note: None,
                head_note: None,
                fork_base: None,
            })
            .unwrap();
        // hold の Epic の成果（マージの確認待ち）
        let c = board
            .add_change(&NewChange {
                epic_id: Some(id),
                repo: "/src/ccc".into(),
                branch: "b".into(),
                base_rev: "a".into(),
                head_rev: "c".into(),
                change_id: "x1".into(),
                title: format!("Change {SECRET}"),
                base_branch: "main".into(),
                held: true,
            })
            .unwrap();
        a.collect(false);
        let lines = a.plan_slack(&s, true, now_ms());
        assert_eq!(
            lines,
            [
                format!("[LLM 基盤] ccc の #{id}「{TITLE}」が人間の判断待ち（相談）"),
                format!("[LLM 基盤] ccc の #{id}「{TITLE}」が人間の判断待ち（レビューの依頼）"),
                format!(
                    "[LLM 基盤] ccc の Change #{}（#{id}「{TITLE}」）がマージの確認待ち",
                    c.id
                ),
            ]
        );
        // 人間が決めてマージ待ちにし、ccc2 のマージが止まった（やり取りから）
        board.approve_change(c.id, "human").unwrap();
        board
            .set_change_blocked(c.id, Some(&format!("その他: 失敗 {SECRET}")))
            .unwrap();
        board
            .add_message(&NewMessage {
                epic_id: Some(id),
                kind: MessageKind::Decision,
                author: "ccc".into(),
                body: format!("止まった {SECRET}"),
                reference: Some(format!("change:{}", c.id)),
                notify_main: true,
            })
            .unwrap();
        a.collect(false);
        let lines = a.plan_slack(&s, true, now_ms());
        assert_eq!(
            lines,
            [format!(
                "[LLM 基盤] ccc の Change #{}（#{id}「{TITLE}」）のマージが止まっている",
                c.id
            )]
        );
        for n in board.notifications_open().unwrap() {
            assert!(!n.text.contains(SECRET) && !n.text.contains("secret-file"));
        }
        // マージの確認待ちは、人間が決めた時点で片付いている
        assert!(
            !board
                .notifications_open()
                .unwrap()
                .iter()
                .any(|n| n.event == NotifyEvent::BundleProposed)
        );
    }

    /// 使い始めたときに今ある状態は知らせない（古い完了を一度に流さない）
    #[test]
    fn existing_states_are_not_told_when_starting() {
        let (board, id) = setup();
        board.set_epic_state(id, EpicState::Done).unwrap();
        msg(&board, Some(id), MessageKind::Ask, None);
        let a = al(&board, "x");
        a.collect(false);
        let s = NotifySettings::default();
        assert!(a.plan_mac(&s, now_ms()).is_empty());
        assert!(a.plan_slack(&s, true, now_ms()).is_empty());
    }

    /// 通知の先ごと・出来事ごとの on/off、URL が無いとき、Slack を遅らせる時間
    #[test]
    fn settings_switch_destinations_and_events() {
        let (board, id) = setup();
        let a = al(&board, "x");
        a.collect(false);
        board.set_epic_state(id, EpicState::Failed).unwrap();
        a.collect(false);
        // macOS は切る、Slack は失敗だけ切る
        let mut s = NotifySettings {
            mac: false,
            ..Default::default()
        };
        s.toggle(Dest::Slack, NotifyEvent::EpicFailed);
        assert!(!s.wants(Dest::Slack, NotifyEvent::EpicFailed));
        assert!(s.wants(Dest::Slack, NotifyEvent::EpicDone));
        assert!(a.plan_mac(&s, now_ms()).is_empty());
        assert!(a.plan_slack(&s, true, now_ms()).is_empty());
        let n = &board.notifications_open().unwrap()[0];
        let n = board.notification_get(n.id).unwrap();
        assert_eq!((n.mac_at, n.slack_at), (Some(SKIPPED), Some(SKIPPED)));
        // 戻すと次の出来事から出る
        s.toggle(Dest::Slack, NotifyEvent::EpicFailed);
        assert!(s.wants(Dest::Slack, NotifyEvent::EpicFailed));
        // URL が無ければ Slack には送らない（出さない印）
        board.set_epic_state(id, EpicState::Cancelled).unwrap();
        a.collect(false);
        assert!(a.plan_slack(&s, false, now_ms()).is_empty());
        // 遅らせる時間: 要対応は N 分経つまで決めない。片付いたら送らない
        let s = NotifySettings {
            slack_delay_min: 5,
            ..Default::default()
        };
        board.set_epic_state(id, EpicState::NeedsDecision).unwrap();
        msg(&board, Some(id), MessageKind::Ask, None);
        a.collect(false);
        let now = now_ms();
        assert!(a.plan_slack(&s, true, now).is_empty());
        assert_eq!(a.plan_slack(&s, true, now + 6 * 60_000).len(), 1);
    }

    /// アカウントごとに表示名が文の先頭に入る（どのアカウントの出来事か分かる）
    #[test]
    fn sentences_carry_the_account_label() {
        for label in ["Claude Max", "会社 Claude", "LLM 基盤"] {
            let (board, id) = setup();
            let a = al(&board, label);
            a.collect(false);
            board.set_epic_state(id, EpicState::Reported).unwrap();
            a.collect(false);
            assert_eq!(
                a.plan_slack(&NotifySettings::default(), true, now_ms()),
                [format!(
                    "[{label}] ccc の #{id}「{TITLE}」が確認待ちで停止中"
                )]
            );
        }
    }

    /// Project の設定（notify_title_off）か、アカウントのレベル S（hide_titles）なら、題名を入れず番号だけ
    #[test]
    fn titles_can_be_left_out() {
        // Project の設定で切る
        let (board, id) = setup();
        let p = board.get_epic(id).unwrap().project_id.unwrap();
        assert!(
            !board.get_project(p).unwrap().notify_title_off,
            "既定は入れる"
        );
        board.set_project_notify_title_off(p, true).unwrap();
        assert!(board.get_project(p).unwrap().notify_title_off);
        let a = al(&board, "A");
        a.collect(false);
        board.set_epic_state(id, EpicState::Reported).unwrap();
        a.collect(false);
        assert_eq!(
            a.plan_slack(&NotifySettings::default(), true, now_ms()),
            [format!("[A] ccc の #{id} が確認待ちで停止中")]
        );
        // レベル S のアカウント（Project の設定は入れる）
        let (board, id) = setup();
        let a = Alerter {
            hide_titles: true,
            ..al(&board, "S")
        };
        a.collect(false);
        board.set_epic_state(id, EpicState::Done).unwrap();
        a.collect(false);
        let lines = a.plan_slack(&NotifySettings::default(), true, now_ms());
        assert_eq!(lines, [format!("[S] ccc の #{id} が完了")]);
        assert!(!lines[0].contains(TITLE));
    }

    /// 設定ファイルの通知の項目に URL の欄は無い（URL は Keychain だけ）
    #[test]
    fn webhook_url_is_not_in_the_config() {
        let mut c: crate::config::Config = serde_json::from_str(r#"{"accounts":[]}"#).unwrap();
        c.notify.slack_off.push(NotifyEvent::EpicDone);
        let j = serde_json::to_value(&c).unwrap();
        let keys: Vec<&String> = j["notify"].as_object().unwrap().keys().collect();
        for k in &keys {
            assert!(!k.contains("url") && !k.contains("webhook"), "{k}");
        }
        assert!(!j.to_string().contains("hooks.slack.com"));
        // 古い設定（notify が無い）は既定（すべて on）
        let c: crate::config::Config = serde_json::from_str(r#"{"accounts":[]}"#).unwrap();
        assert_eq!(c.notify, NotifySettings::default());
        assert!(c.notify.mac && c.notify.slack);
    }
}

/// 「消す」: Main session を止めてから消した時刻を残す（止めるまでに書かれた会話も渡さない）。決まりごと・短期の記憶は残る
#[test]
fn clearing_recall_stops_main_first() {
    let board = Board::open_in_memory().unwrap();
    board.add_rule("決まりごと").unwrap();
    board.add_memo("短期の記憶").unwrap();
    let mut stopped_at = None;
    let at = clear_after_stop(&board, || {
        assert_eq!(
            board.recall_cleared_at().unwrap(),
            None,
            "止める前は消さない"
        );
        stopped_at = Some(ccc2_board::now_ms());
    })
    .unwrap();
    assert!(at >= stopped_at.unwrap());
    assert_eq!(board.recall_cleared_at().unwrap(), Some(at));
    assert_eq!(board.list_rules().unwrap().len(), 1);
    assert_eq!(board.list_memos().unwrap().len(), 1);
}

/// 知らせは Project ごとに分け、1 つの Project の分には札を付ける（specs/ccc2/threads.md 4 章）
#[test]
fn notifications_are_grouped_and_tagged_by_project() {
    use super::notify::notification_groups;
    let b = Board::open_in_memory().unwrap();
    let mut pids = vec![];
    for name in ["web", "infra"] {
        let p = b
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
        pids.push(p.id);
    }
    let epic = |pid: i64| {
        b.create_epic(&NewEpic {
            cwd: "/tmp".into(),
            project_id: Some(pid),
            ..NewEpic::new("調査", "g")
        })
        .unwrap()
        .id
    };
    let (w, i) = (epic(pids[0]), epic(pids[1]));
    let mk = |epic_id: Option<i64>, reference: Option<String>| {
        b.add_message(&NewMessage {
            epic_id,
            kind: MessageKind::Ask,
            author: "x".into(),
            body: "どうしますか".into(),
            reference,
            notify_main: true,
        })
        .unwrap()
    };
    let msgs = vec![
        mk(Some(w), None),
        mk(Some(i), None),
        mk(None, Some(format!("project:{}", pids[0]))),
        mk(None, None),
    ];
    let g = notification_groups(&b, &msgs);
    let names: Vec<(Option<&str>, usize)> =
        g.iter().map(|(p, v)| (p.as_deref(), v.len())).collect();
    assert_eq!(names, vec![(Some("web"), 2), (Some("infra"), 1), (None, 1)]);
    let text = compose_notification(&b, &g[0].1);
    assert!(
        text.starts_with("[ccc] [Project: web] Task Board からの知らせ（2 件）"),
        "{text}"
    );
    // Project の無いもの・混ざったものには札を付けない
    let text = compose_notification(&b, &g[2].1);
    assert!(
        text.starts_with("[ccc] Task Board からの知らせ（1 件）"),
        "{text}"
    );
    let text = compose_notification(&b, &msgs);
    assert!(
        text.starts_with("[ccc] Task Board からの知らせ（4 件）"),
        "{text}"
    );
}

/// 入力を届けた後は、作業中を見てから待機中に戻るまで（見えなければ一定の時間まで）答え終わったとしない
#[test]
fn main_turn_settles_after_busy_then_idle() {
    use super::notify::MainTurn;
    let mut t = MainTurn::default();
    assert!(t.settled(true), "まだ何も届けていない");
    let mut t = MainTurn::started();
    assert!(
        !t.settled(true),
        "届けた直後の待機中は、まだ始まっていないだけ"
    );
    assert!(!t.settled(false));
    assert!(t.settled(true));
}

/// 人間の入力の猶予: 猶予の間は渡さず、同じ宛先の後ろも待つ（順番を入れ替えない）。今すぐ渡す・過ぎたものは渡す
///
/// 入れた時刻（created_at）は、Board が入れたときの時計を使わずに決めた値に置き換える。
/// 前は 1 つ目の時刻だけを基準にしていたため、2 つ目を入れる間にミリ秒が進むと 2 つ目の猶予が 1 ms 遅れて終わり、
/// 「過ぎたら全部渡す」が時々落ちていた（Epic #206）。
#[test]
fn human_inputs_wait_for_the_grace_in_order() {
    use super::notify::deliverable;
    const T: i64 = 1_000_000;
    let b = Board::open_in_memory().unwrap();
    let first = b.enqueue_human(launch::MAIN, "1 つ目").unwrap();
    let second = b.enqueue_human(launch::MAIN, "2 つ目").unwrap();
    let ccc = b.enqueue(launch::MAIN, "[ccc] 知らせ").unwrap();
    let other = b.enqueue_human("epic-1", "Epic Agent へ").unwrap();
    // 1 つ目は T、2 つ目以降は 2 秒後に入れたことにする
    let pending = || {
        b.pending_outbox()
            .unwrap()
            .into_iter()
            .map(|mut i| {
                i.created_at = if i.id == first { T } else { T + 2_000 };
                i
            })
            .collect::<Vec<_>>()
    };
    let ready = |_: &str| true;
    let ids = |v: Vec<OutboxItem>| v.into_iter().map(|i| i.id).collect::<Vec<_>>();
    let held = HashSet::new();
    let go = |now: i64| ids(deliverable(pending(), &held, &ready, 10_000, now));
    // 猶予の間: Main 宛は 1 つ目の猶予で止まる（後ろの ccc2 の知らせも追い越さない）。Epic Agent 宛は待たない
    assert_eq!(go(T + 5_000), [other]);
    // 1 つ目の猶予だけ過ぎた: 1 つ目は渡し、2 つ目の猶予で止まる（後ろの知らせは追い越さない）
    assert_eq!(go(T + 10_000), [first, other]);
    assert_eq!(go(T + 11_999), [first, other]);
    // すべて過ぎたら古い順に渡す
    assert_eq!(go(T + 12_000), [first, second, ccc, other]);
    // 「今すぐ渡す」は猶予の間でも渡す。後ろの 2 つ目は自分の猶予を待つ
    b.outbox_urgent(first).unwrap();
    assert_eq!(go(T + 1_000), [first, other]);
    // 猶予 0 なら、すべて入れた直後でもすぐ渡す
    assert_eq!(
        ids(deliverable(pending(), &held, &ready, 0, T + 2_000)),
        [first, second, ccc, other]
    );
    // 止めている宛先・用意ができていない宛先には渡さない
    let held: HashSet<String> = [launch::MAIN.to_string()].into();
    assert_eq!(
        ids(deliverable(pending(), &held, &ready, 0, T + 2_000)),
        [other]
    );
    let only_epic = |t: &str| t != launch::MAIN;
    assert_eq!(
        ids(deliverable(
            pending(),
            &HashSet::new(),
            &only_epic,
            0,
            T + 2_000
        )),
        [other]
    );
}

fn st(state: &str, kind: Option<&str>, msg: Option<&str>) -> Status {
    Status {
        state: state.into(),
        kind: kind.map(Into::into),
        msg: msg.map(Into::into),
        app: None,
    }
}

/// 403（Please run /login）で回を終えた印（blocked・kind=auth）は入力を受け付ける（自動の促し・epic_instruct を届ける）。
/// 権限の確認・質問・画面の確認の blocked と、状態の報告が無いときは受け付けない（Epic #215）
#[test]
fn a_login_error_takes_input_but_dialogs_do_not() {
    use super::notify::takes_input;
    assert!(takes_input(Some(&st(
        "blocked",
        Some("auth"),
        Some("Please run /login")
    ))));
    assert!(takes_input(Some(&st("idle", None, None))));
    assert!(takes_input(Some(&st("working", None, None))));
    assert!(!takes_input(Some(&st("blocked", Some("permission"), None))));
    assert!(!takes_input(Some(&st("blocked", Some("question"), None))));
    assert!(!takes_input(Some(&st(
        "blocked",
        Some(SCREEN_PROMPT_KIND),
        None
    ))));
    assert!(!takes_input(Some(&st("blocked", None, None))));
    assert!(!takes_input(None));
}

/// ログインのエラーの印は Epic を要判断にせず、Main にも人間にも「権限の確認」として知らせない
/// （#159 の決まり: 一時的な 403 は記録だけで促し直す）。前に要判断にしていたら実行中に戻す
#[test]
fn a_login_error_does_not_make_the_epic_need_a_decision() {
    use super::alerts::Alerter;
    use super::runtime::epic_status;
    let board = Board::open_in_memory().unwrap();
    let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let al = Alerter {
        board: &board,
        account_id: "acct",
        account_label: "acct",
        hide_titles: false,
    };
    let mut blocked = HashSet::new();
    let auth = st(
        "blocked",
        Some("auth"),
        Some("Please run /login · API Error: 403 Forbidden"),
    );
    epic_status(&board, &al, &mut blocked, e.id, Some(&auth)).unwrap();
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
    assert!(
        !board
            .messages_for_epic(e.id)
            .unwrap()
            .iter()
            .any(|m| m.kind == MessageKind::Decision || m.notify_main != 0)
    );
    assert!(board.notifications_open().unwrap().is_empty());
    // 権限の確認で要判断になった後に、ログインのエラーの印に変わったら実行中に戻す
    let perm = st("blocked", Some("permission"), Some("approve Write"));
    epic_status(&board, &al, &mut blocked, e.id, Some(&perm)).unwrap();
    assert_eq!(
        board.get_epic(e.id).unwrap().state,
        EpicState::NeedsDecision
    );
    epic_status(&board, &al, &mut blocked, e.id, Some(&auth)).unwrap();
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
}

/// 終わった Epic あての古い送信待ち（起動に失敗した後・閉じた後に送られたもの）は、片付けた後には
/// 「届いていません」の知らせの対象に残らない。動いている Epic あては今どおり知らせの対象（#215）
#[test]
fn late_notice_skips_inputs_to_finished_epics() {
    use super::notify::{LATE_DELIVERY_MS, late_items};
    let b = Board::open_in_memory().unwrap();
    let new = |t: &str| NewEpic::new(t, "g");
    let done = b.create_epic(&new("閉じた")).unwrap();
    let cancelled = b.create_epic(&new("起動に失敗して中止")).unwrap();
    let running = b.create_epic(&new("動いている")).unwrap();
    for e in [&done, &cancelled, &running] {
        b.set_epic_state(e.id, EpicState::Running).unwrap();
        b.enqueue(&e.agent_name(), "[ccc] 人間からの指示: 続けて")
            .unwrap();
    }
    b.set_epic_state(done.id, EpicState::Done).unwrap();
    b.set_epic_state(cancelled.id, EpicState::Cancelled)
        .unwrap();
    assert_eq!(b.outbox_drop_finished().unwrap(), 2);
    let items = b.pending_outbox().unwrap();
    let late = late_items(
        &items,
        &HashSet::new(),
        items[0].created_at + LATE_DELIVERY_MS * 1000,
    );
    assert_eq!(
        late.iter().map(|i| i.target.clone()).collect::<Vec<_>>(),
        [running.agent_name()]
    );
}

/// 「届いていません」と知らせた印は送信待ちの行に残るので、ccc2 を起動し直して（Board を開き直して）も
/// 同じ入力は 2 回知らせない。新しい入力は知らせる。送った・取り消した入力は送信待ちから外れ、印も片付く
#[test]
fn late_notice_survives_a_restart() {
    use super::notify::{LATE_DELIVERY_MS, late_items};
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("board.db");
    let none = HashSet::new();
    let late_ids = |b: &Board| {
        let items = b.pending_outbox().unwrap();
        let now = items.iter().map(|i| i.created_at).max().unwrap_or(0) + LATE_DELIVERY_MS;
        late_items(&items, &none, now)
            .into_iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
    };
    // 1 回目の起動: 届かない入力を知らせ、印を付ける
    let (first, sent, cancelled) = {
        let b = Board::open(&path).unwrap();
        let first = b.enqueue("epic-1", "[ccc] 続けて").unwrap();
        let sent = b.enqueue("epic-2", "[ccc] 届く").unwrap();
        let cancelled = b.enqueue("epic-3", "[ccc] 取り消す").unwrap();
        assert_eq!(late_ids(&b), [first, sent, cancelled]);
        for id in [first, sent, cancelled] {
            assert!(b.outbox_late_noticed(id).unwrap());
        }
        assert!(!b.outbox_late_noticed(first).unwrap(), "印は 1 回だけ付く");
        assert!(late_ids(&b).is_empty());
        (first, sent, cancelled)
    };
    // 起動し直す（メモリの状態は無くなる）: 同じ入力は知らせず、新しい入力だけを知らせる
    let b = Board::open(&path).unwrap();
    let item = |id| b.pending_outbox().unwrap().into_iter().find(|i| i.id == id);
    assert!(item(first).unwrap().late_noticed_at.is_some());
    assert!(late_ids(&b).is_empty());
    let second = b.enqueue("epic-1", "[ccc] もう一つ").unwrap();
    assert_eq!(late_ids(&b), [second]);
    // 届いた・取り消した入力は送信待ちから外れ、印を付け直せない
    assert!(b.outbox_claim(sent).unwrap());
    b.outbox_sent(sent).unwrap();
    assert!(b.outbox_cancel(cancelled).unwrap().is_some());
    assert!(item(sent).is_none() && item(cancelled).is_none());
    assert!(!b.outbox_late_noticed(sent).unwrap());
    assert!(!b.outbox_late_noticed(cancelled).unwrap());
}

/// Epic Agent への送信待ちが 2 分届かなければ、理由を添えて知らせる対象になる。
/// Main 宛て・人間が止めている宛先・知らせ済みのものは除く
#[test]
fn late_inputs_to_epic_agents_are_noticed_once_with_the_reason() {
    use super::notify::{LATE_DELIVERY_MS, late_items, late_reason};
    const T: i64 = 1_000_000;
    let b = Board::open_in_memory().unwrap();
    let to_epic = b
        .enqueue("epic-1", "[ccc] Main session からの指示: 続けて")
        .unwrap();
    let to_main = b.enqueue(launch::MAIN, "[ccc] 知らせ").unwrap();
    let to_held = b.enqueue("epic-2", "[ccc] 止めた宛先").unwrap();
    let items: Vec<OutboxItem> = b
        .pending_outbox()
        .unwrap()
        .into_iter()
        .map(|mut i| {
            i.created_at = T;
            i
        })
        .collect();
    let held: HashSet<String> = ["epic-2".to_string()].into();
    let ids = |v: Vec<&OutboxItem>| v.into_iter().map(|i| i.id).collect::<Vec<_>>();
    assert!(late_items(&items, &held, T + LATE_DELIVERY_MS - 1).is_empty());
    assert_eq!(
        ids(late_items(&items, &held, T + LATE_DELIVERY_MS)),
        [to_epic]
    );
    let mut noticed = items;
    noticed[0].late_noticed_at = Some(T + LATE_DELIVERY_MS);
    assert!(late_items(&noticed, &held, T + LATE_DELIVERY_MS * 5).is_empty());
    let _ = (to_main, to_held);

    // 理由
    let view = |live: bool, status: Option<Status>| AgentView {
        live,
        status,
        ..Default::default()
    };
    assert!(late_reason(None, None).contains("端末が動いていません"));
    assert!(late_reason(Some(&view(false, None)), None).contains("端末が動いていません"));
    assert!(late_reason(Some(&view(true, None)), None).contains("まだ状態を報告していません"));
    let r = late_reason(
        Some(&view(
            true,
            Some(st("blocked", Some("permission"), Some("approve Write"))),
        )),
        None,
    );
    assert!(
        r.contains("確認の画面で止まって") && r.contains("approve Write"),
        "{r}"
    );
    let r = late_reason(
        Some(&view(
            true,
            Some(st("blocked", Some(SCREEN_PROMPT_KIND), Some("--add-dir"))),
        )),
        None,
    );
    assert!(
        r.contains("Claude Code の確認の画面") && r.contains("--add-dir"),
        "{r}"
    );
    let r = late_reason(Some(&view(true, Some(st("idle", None, None)))), Some("io"));
    assert!(r.contains("送れませんでした: io"), "{r}");
    let r = late_reason(Some(&view(true, Some(st("idle", None, None)))), None);
    assert!(r.contains("入力している途中"), "{r}");
}

/// 答えの要らない知らせ（マージの結果など）だけでは Main session を起こさず、次の入力に添えて渡す。
/// 答えの要る知らせ・Main が動いている間・溜まりすぎ（件数・時間）のときは渡す（Epic #222 の A4）
#[test]
fn quiet_notifications_wait_for_the_next_input() {
    use super::notify::{
        QUIET_MAX_AGE_MS, QUIET_MAX_COUNT, notification_groups, pick_notifications,
    };
    let b = Board::open_in_memory().unwrap();
    let mut pids = vec![];
    for name in ["web", "infra"] {
        let p = b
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
        pids.push(p.id);
    }
    let epic = |pid: i64| {
        b.create_epic(&NewEpic {
            cwd: "/src".into(),
            project_id: Some(pid),
            ..NewEpic::new("調査", "g")
        })
        .unwrap()
        .id
    };
    let (w, i) = (epic(pids[0]), epic(pids[1]));
    let merged = |epic_id: i64| {
        crate::msg::ccc_msg(
            Some(epic_id),
            MessageKind::Report,
            "Change #1「x」を main にマージしました",
        )
        .reference("change:1".into())
        .notify(true)
    };
    // 書くと「添えて渡す」印で残り、未通知の一覧には入る
    let q = b.add_quiet_message(&merged(w)).unwrap();
    assert!(q.is_quiet());
    assert!(!b.add_message(&merged(w)).unwrap().is_quiet());
    b.mark_main_notified(&[q.id + 1]).unwrap();
    let pending = b.pending_main_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    let now = q.created_at;
    let web = Some("web".to_string());

    // 1. Main が待機中なら、同じ Project の入力の後でも、答え終わった後でも渡さない
    let g = notification_groups(&b, &pending);
    assert!(pick_notifications(&g, web.as_ref(), true, false, now).is_none());
    assert!(pick_notifications(&g, None, true, false, now).is_none());
    // 2. 人間の発言などで Main が動いている間は、同じ Project の分を添える
    assert_eq!(
        pick_notifications(&g, web.as_ref(), false, true, now)
            .unwrap()
            .len(),
        1
    );
    //    札の無い入力なら Project をまたいで添える。別の Project の入力の間は添えない
    assert_eq!(
        pick_notifications(&g, None, false, true, now)
            .unwrap()
            .len(),
        1
    );
    assert!(pick_notifications(&g, Some(&"infra".to_string()), false, true, now).is_none());
    // 3. 溜まりすぎたら、Main を起こしてでも渡す（時間）
    assert!(pick_notifications(&g, None, true, false, now + QUIET_MAX_AGE_MS).is_some());
    //    （件数）
    for _ in 1..QUIET_MAX_COUNT {
        b.add_quiet_message(&merged(w)).unwrap();
    }
    let g = notification_groups(&b, &b.pending_main_notifications().unwrap());
    assert_eq!(
        pick_notifications(&g, None, true, false, now)
            .unwrap()
            .len(),
        QUIET_MAX_COUNT
    );
    for m in b.pending_main_notifications().unwrap() {
        b.mark_main_notified(&[m.id]).unwrap();
    }
    // 4. 答えの要る知らせが来たら、同じ Project の答えの要らない知らせも一緒に渡す。ほかの Project の分は待つ
    b.add_quiet_message(&merged(w)).unwrap();
    b.add_quiet_message(&merged(i)).unwrap();
    b.add_message(&NewMessage {
        epic_id: Some(w),
        kind: MessageKind::Ask,
        author: "epic-1".into(),
        body: "どうしますか".into(),
        reference: None,
        notify_main: true,
    })
    .unwrap();
    let g = notification_groups(&b, &b.pending_main_notifications().unwrap());
    let got = pick_notifications(&g, None, true, false, now).unwrap();
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|m| m.epic_id == Some(w)));
    let text = super::notify::compose_notification(&b, &got);
    assert!(
        text.contains("の成果のマージ: ") && text.contains("相談 msg #"),
        "{text}"
    );
    b.mark_main_notified(&got.iter().map(|m| m.id).collect::<Vec<_>>())
        .unwrap();
    let g = notification_groups(&b, &b.pending_main_notifications().unwrap());
    assert!(
        pick_notifications(&g, None, true, false, now).is_none(),
        "infra の分は待つ"
    );
}

/// 認証の欠落の 401 は、Epic のやり取りに理由と立て直しの手順を書いて Main に知らせ、人間にも通知する。
/// 戻ったら通知を片付ける。Main session なら Main あての通知だけ（Epic #264）
#[test]
fn missing_auth_401_is_told_with_the_reason_and_the_steps() {
    use super::alerts::Alerter;
    use super::login::{missing_auth_cleared, missing_auth_found};
    let board = Board::open_in_memory().unwrap();
    let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let al = Alerter {
        board: &board,
        account_id: "acct",
        account_label: "acct",
        hide_titles: false,
    };
    let line = "API Error: 401 認証トークンが指定されていません。Authorization ヘッダーに `Bearer <token>` を設定してください。";
    let text = missing_auth_found(&board, &al, &e.agent_name(), line);
    let msgs = board.messages_for_epic(e.id).unwrap();
    let m = msgs.iter().find(|m| m.body == text).unwrap();
    assert_eq!(m.notify_main, 1);
    assert!(m.body.contains("続きを促しません") && m.body.contains("epic_retry"));
    assert!(!m.body.contains("403"));
    // Epic を要判断にはしない（起こし直しは Main か人間が決める）
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
    let open = board.notifications_open().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].event, NotifyEvent::AuthExpired);
    assert!(
        open[0].text.contains("認証の欠落（401）"),
        "{}",
        open[0].text
    );
    // 同じ key は重ねない
    missing_auth_found(&board, &al, &e.agent_name(), line);
    assert_eq!(board.notifications_open().unwrap().len(), 1);
    missing_auth_cleared(&al, &e.agent_name());
    assert!(board.notifications_open().unwrap().is_empty());
    // Main session: やり取りには書かず、Main あての通知
    missing_auth_found(&board, &al, launch::MAIN, line);
    let open = board.notifications_open().unwrap();
    assert!(
        open[0].text.contains("Main session が認証の欠落（401）"),
        "{}",
        open[0].text
    );
}
