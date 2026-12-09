//! 実行基盤ごと止まったときの、Epic Agent の自動の起こし直し（docs/ccc2-runtime-missed.md 6 章）。
//!
//! 実行基盤（端末）は使わず、見張り（watch_epics）が呼ぶ `settle_gone_epic` に終わり方（AgentExit）を渡して、
//! Task Board に残るもの（状態・回数・やり直しの説明・やり取り・Main への知らせ）と、
//! 起動の順番（`start_order`。同時に動かせる数と優先度）を確かめる。

use super::runtime::{GoneOutcome, settle_gone_epic};
use super::*;

fn exit(reason: Option<&str>) -> AgentExit {
    AgentExit {
        code: None,
        reason: reason.map(str::to_string),
    }
}

/// 作業ディレクトリ（cwd）が実在する、動いている Epic。
fn running(board: &Board, dir: &std::path::Path, title: &str, priority: Priority) -> Epic {
    let e = board
        .create_epic(&NewEpic {
            cwd: dir.display().to_string(),
            priority,
            ..NewEpic::new(title, "g")
        })
        .unwrap();
    board.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    board.get_epic(e.id).unwrap()
}

/// 「実行基盤ごと止まった」理由のどれでも、動いていた Epic は失敗にならず、待機に戻って 1 回だけ起こし直す。
/// Epic の記録に残り、Main session には答えの要らない知らせとして渡る。起こし直す Epic Agent への説明も残る
#[test]
fn runtime_gone_epic_is_resumed_once_instead_of_failing() {
    let t = tempfile::tempdir().unwrap();
    for reason in [
        "holder_lost",
        "stopped_by_restart",
        "server_stop",
        "host_shutdown",
    ] {
        let board = Board::open_in_memory().unwrap();
        let e = running(&board, t.path(), "e", Priority::Normal);
        let out = settle_gone_epic(&board, &e, Some(&exit(Some(reason)))).unwrap();
        let GoneOutcome::AutoResumed(body) = out else {
            panic!("{reason}: 起こし直さなかった: {out:?}");
        };
        assert!(body.contains(reason), "{body}");
        assert!(body.contains("自動で起こし直します"), "{body}");

        let now = board.get_epic(e.id).unwrap();
        assert_eq!(now.state, EpicState::Pending, "{reason}");
        assert_eq!(now.auto_resumed, 1);
        assert_eq!(now.agent, None);
        let brief = now.retry_brief.clone().unwrap();
        assert!(brief.contains("自動で起こし直しました"), "{brief}");
        assert!(brief.contains(reason), "{brief}");
        // 待機に戻したので、見張りの起動（start_ready_epics）の対象になる
        assert_eq!(
            board
                .ready_epics()
                .unwrap()
                .iter()
                .map(|x| x.id)
                .collect::<Vec<_>>(),
            vec![e.id]
        );

        // Epic の記録（やり取り）に残り、失敗のやり取りは無い
        let msgs = board.messages_for_epic(e.id).unwrap();
        assert!(msgs.iter().all(|m| m.kind != MessageKind::Failure));
        let note = msgs.iter().find(|m| m.body == body).unwrap();
        assert_eq!(note.kind, MessageKind::System);
        // Main session には答えの要らない知らせ（次の入力に添えて渡す）として渡る
        assert!(note.is_quiet());
        assert!(
            board
                .pending_main_notifications()
                .unwrap()
                .iter()
                .any(|m| m.id == note.id)
        );
        // 失敗の理由にはならない（起こし直した Epic Agent に失敗と伝えない）
        assert_eq!(board.failure_reason(e.id).unwrap(), None);
    }
}

/// 要判断（相談の答え待ちなど）の Epic も、動いていたので起こし直す
#[test]
fn needs_decision_epic_is_also_resumed() {
    let t = tempfile::tempdir().unwrap();
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, t.path(), "e", Priority::Normal);
    board
        .set_epic_state(e.id, EpicState::NeedsDecision)
        .unwrap();
    let e = board.get_epic(e.id).unwrap();
    let out = settle_gone_epic(&board, &e, Some(&exit(Some("holder_lost")))).unwrap();
    assert!(matches!(out, GoneOutcome::AutoResumed(_)), "{out:?}");
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Pending);
}

/// 起こし直した後にもう一度実行基盤ごと止まったら、今までどおり失敗にする（2 回目は起こし直さない）
#[test]
fn second_runtime_stop_fails_as_before() {
    let t = tempfile::tempdir().unwrap();
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, t.path(), "e", Priority::Normal);
    let gone = exit(Some("holder_lost"));
    assert!(matches!(
        settle_gone_epic(&board, &e, Some(&gone)).unwrap(),
        GoneOutcome::AutoResumed(_)
    ));
    // start_epic が起こし直した（Epic Agent の名前を付け、実行中にする）
    board.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let e = board.get_epic(e.id).unwrap();

    let out = settle_gone_epic(&board, &e, Some(&gone)).unwrap();
    let GoneOutcome::Failed(why) = out else {
        panic!("2 回目も起こし直した: {out:?}");
    };
    assert!(why.contains("実行基盤ごと止まった"), "{why}");
    assert!(why.contains("自動では起こし直しません"), "{why}");
    assert!(why.contains("2 回目"), "{why}");
    let now = board.get_epic(e.id).unwrap();
    assert_eq!(now.state, EpicState::Failed);
    assert_eq!(now.auto_resumed, 1);
    assert_eq!(board.failure_reason(e.id).unwrap(), Some(why));
}

/// エージェントだけが終了・止められた・不明（理由が無い・知らない理由・一覧から消えた）は、
/// 今までどおり失敗にする（起こし直さない）
#[test]
fn other_endings_fail_as_before() {
    let t = tempfile::tempdir().unwrap();
    let cases: [(Option<AgentExit>, &str); 6] = [
        (Some(exit(Some("exited"))), "エージェントだけが終了"),
        (Some(exit(Some("signaled"))), "エージェントだけが終了"),
        (Some(exit(Some("killed"))), "止められました"),
        (Some(exit(Some("mystery"))), "理由 mystery"),
        (Some(exit(None)), "分かりません"),
        (None, "分かりません"),
    ];
    for (end, want) in cases {
        let board = Board::open_in_memory().unwrap();
        let e = running(&board, t.path(), "e", Priority::Normal);
        let out = settle_gone_epic(&board, &e, end.as_ref()).unwrap();
        let GoneOutcome::Failed(why) = out else {
            panic!("{end:?}: 起こし直した: {out:?}");
        };
        assert!(why.contains(want), "{end:?}: {why}");
        assert!(!why.contains("自動では起こし直しません"), "{why}");
        let now = board.get_epic(e.id).unwrap();
        assert_eq!(now.state, EpicState::Failed);
        assert_eq!(now.auto_resumed, 0);
        assert!(now.retry_brief.is_none());
        let msgs = board.messages_for_epic(e.id).unwrap();
        let fail = msgs
            .iter()
            .find(|m| m.kind == MessageKind::Failure)
            .unwrap();
        // 失敗はすぐ Main session に渡す（答えの要る知らせ）
        assert!(!fail.is_quiet());
        assert_eq!(fail.notify_main, ccc2_board::NOTIFY_PENDING);
    }
}

/// 作業ディレクトリ（worktree・その場の作業ディレクトリ）が無いときは、実行基盤ごと止まっても失敗にする
#[test]
fn missing_workdir_fails_even_when_runtime_stopped() {
    let t = tempfile::tempdir().unwrap();
    let gone = exit(Some("host_shutdown"));

    // worktree が消えている
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, t.path(), "e", Priority::Normal);
    let wt = t.path().join("gone-worktree");
    board
        .set_epic_workdir(e.id, &wt.display().to_string(), Some("b"), None)
        .unwrap();
    let e = board.get_epic(e.id).unwrap();
    let GoneOutcome::Failed(why) = settle_gone_epic(&board, &e, Some(&gone)).unwrap() else {
        panic!("worktree が無いのに起こし直した");
    };
    assert!(why.contains("自動では起こし直しません"), "{why}");
    assert!(why.contains("片付けられている"), "{why}");
    assert_eq!(board.get_epic(e.id).unwrap().auto_resumed, 0);

    // worktree を使わない Epic の作業ディレクトリが無い
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, &t.path().join("no-such-dir"), "e", Priority::Normal);
    let GoneOutcome::Failed(why) = settle_gone_epic(&board, &e, Some(&gone)).unwrap() else {
        panic!("作業ディレクトリが無いのに起こし直した");
    };
    assert!(why.contains("作業ディレクトリ"), "{why}");
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Failed);
}

/// 完了を報告した（確認待ちの）Epic は、実行基盤ごと止まっても失敗にせず確認待ちのまま残す。
/// Epic Agent の名前を外し、記録と Main への答えの要らない知らせに残す。閉じることも、続けることもできる
#[test]
fn reported_epic_stays_reported_after_runtime_stop() {
    let t = tempfile::tempdir().unwrap();
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, t.path(), "e", Priority::Normal);
    board.set_epic_state(e.id, EpicState::Reported).unwrap();
    let e = board.get_epic(e.id).unwrap();
    let out = settle_gone_epic(&board, &e, Some(&exit(Some("holder_lost")))).unwrap();
    let GoneOutcome::KeptReported(body) = out else {
        panic!("確認待ちのまま残さなかった: {out:?}");
    };
    assert!(body.contains("確認待ちのまま残します"), "{body}");
    assert!(body.contains("holder_lost"), "{body}");
    let now = board.get_epic(e.id).unwrap();
    assert_eq!(now.state, EpicState::Reported);
    // 名前を外したので、見張りはこの Epic を見なくなる（知らせは 1 回だけ）
    assert_eq!(now.agent, None);
    assert_eq!(now.auto_resumed, 0);
    let msgs = board.messages_for_epic(e.id).unwrap();
    assert!(msgs.iter().all(|m| m.kind != MessageKind::Failure));
    assert!(msgs.iter().any(|m| m.body == body && m.is_quiet()));
    // 起動の対象ではない（Main が決めるまで待つ）
    assert!(board.ready_epics().unwrap().is_empty());

    // 続ける（epic_instruct・画面の入力・レビューの結果）: 待機に戻り、ccc2 が起こし直す
    board.resume_reported(e.id).unwrap();
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Pending);
    assert_eq!(
        board
            .ready_epics()
            .unwrap()
            .iter()
            .map(|x| x.id)
            .collect::<Vec<_>>(),
        vec![e.id]
    );
}

/// 確認待ちの Epic でも、エージェントだけが終了・止められた・不明なら今までどおり失敗にする
#[test]
fn reported_epic_fails_when_only_the_agent_ended() {
    let t = tempfile::tempdir().unwrap();
    let board = Board::open_in_memory().unwrap();
    let e = running(&board, t.path(), "e", Priority::Normal);
    board.set_epic_state(e.id, EpicState::Reported).unwrap();
    let e = board.get_epic(e.id).unwrap();
    let out = settle_gone_epic(&board, &e, Some(&exit(Some("exited")))).unwrap();
    assert!(matches!(out, GoneOutcome::Failed(_)), "{out:?}");
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Failed);
}

/// 起こし直す Epic も、同時に動かせる数（max_workers）と優先度を守って起動する。溢れたものは待機のまま待つ
#[test]
fn resumed_epics_wait_for_a_free_slot_in_priority_order() {
    let t = tempfile::tempdir().unwrap();
    let board = Board::open_in_memory().unwrap();
    let low = running(&board, t.path(), "low", Priority::Low);
    let high = running(&board, t.path(), "high", Priority::High);
    let normal = running(&board, t.path(), "normal", Priority::Normal);
    let gone = exit(Some("stopped_by_restart"));
    // 実行基盤ごと止まったので、3 つとも起こし直しの列に入る（番号の順に見張りが見る）
    for e in [&low, &high, &normal] {
        assert!(matches!(
            settle_gone_epic(&board, e, Some(&gone)).unwrap(),
            GoneOutcome::AutoResumed(_)
        ));
    }
    // ほかに動いている Epic が 1 つあり、同時に動かせるのは 2 つ: 空きは 1 つで、優先度の高いものから
    let other = running(&board, t.path(), "other", Priority::Normal);
    let all = board.list_epics().unwrap();
    let (_, start) = start_order(board.ready_epics().unwrap(), &all, 2);
    assert_eq!(
        start.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![high.id]
    );
    // 動いている Epic が終われば、次に高いものが起動する（残りは待機のまま）
    board.set_epic_state(other.id, EpicState::Done).unwrap();
    board.set_epic_state(high.id, EpicState::Running).unwrap();
    let all = board.list_epics().unwrap();
    let (_, start) = start_order(board.ready_epics().unwrap(), &all, 2);
    assert_eq!(
        start.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![normal.id]
    );
    assert_eq!(board.get_epic(low.id).unwrap().state, EpicState::Pending);
}
