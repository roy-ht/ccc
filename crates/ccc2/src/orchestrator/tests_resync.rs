//! 実行基盤の出来事を取りこぼした（missed）ときの取り直しと、終わり方ごとの失敗の理由
//! （docs/ccc2-runtime-missed.md）。
//!
//! 取り直し（resync）が一覧を当てる部分（apply_list）と、変わったものを Epic の判断（epic_status）へ
//! 渡す流れ、終わり方の分類（AgentEnd）と失敗の理由の文（agent_end_failure）を確かめる。

use super::alerts::Alerter;
use super::runtime::{AgentEnd, agent_end_failure, apply_list, epic_status};
use super::*;

fn st(state: &str) -> Status {
    Status {
        state: state.into(),
        kind: None,
        msg: None,
        app: None,
    }
}

fn term(address: &str, name: &str, live: bool, status: Option<Status>) -> TerminalInfo {
    TerminalInfo {
        address: address.into(),
        name: Some(name.into()),
        state: if live { "live" } else { "finished" }.into(),
        status,
        ..Default::default()
    }
}

fn finished(address: &str, name: &str, reason: Option<&str>, code: Option<i32>) -> TerminalInfo {
    TerminalInfo {
        exit_code: code,
        reason: reason.map(str::to_string),
        ..term(address, name, false, None)
    }
}

struct World {
    agents: HashMap<String, AgentView>,
    names: HashMap<String, String>,
    screen: HashMap<String, Option<Status>>,
}

impl World {
    fn new() -> World {
        World {
            agents: HashMap::new(),
            names: HashMap::new(),
            screen: HashMap::new(),
        }
    }
    fn apply(&mut self, list: Vec<TerminalInfo>) -> super::runtime::Resynced {
        apply_list(&mut self.agents, &mut self.names, &mut self.screen, list)
    }
}

/// ccc2 を開いた直後の最初の読み込みでは、すでにある状態を変化として扱わない（判断をやり直さない）
#[test]
fn first_load_is_not_a_change() {
    let mut w = World::new();
    let r = w.apply(vec![term("t1", "epic-1", true, Some(st("blocked")))]);
    assert!(r.status.is_empty() && r.ended.is_empty(), "{r:?}");
    let a = &w.agents["epic-1"];
    assert!(a.live && a.exit.is_none());
    assert_eq!(a.status, Some(st("blocked")));
    assert_eq!(w.names["t1"], "epic-1");
}

/// 取りこぼした間に確認待ちになった Epic Agent は、取り直しで変化として返り、Epic を要判断にする。
/// 確認が済んで作業に戻ったことも、取り直しで実行中に戻る
#[test]
fn blocked_while_missed_reaches_the_epic() {
    let board = Board::open_in_memory().unwrap();
    let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let name = format!("epic-{}", e.id);
    let al = Alerter {
        board: &board,
        account_id: "acct",
        account_label: "acct",
        hide_titles: false,
    };
    let mut blocked = HashSet::new();
    let mut w = World::new();
    w.apply(vec![term("t1", &name, true, Some(st("working")))]);
    // 出来事を取りこぼした間に blocked になっていた
    let r = w.apply(vec![term("t1", &name, true, Some(st("blocked")))]);
    assert_eq!(r.status, vec![(name.clone(), Some(st("blocked")))]);
    assert!(r.ended.is_empty());
    // Orchestrator::resync は、変わったものを on_status に渡す（Epic の部分は epic_status）
    for (n, s) in &r.status {
        let id = launch::epic_id_of_agent(n).unwrap();
        epic_status(&board, &al, &mut blocked, id, s.as_ref()).unwrap();
    }
    assert_eq!(
        board.get_epic(e.id).unwrap().state,
        EpicState::NeedsDecision
    );
    // 変わっていなければ何も返さない（知らせが重ならない）
    let r = w.apply(vec![term("t1", &name, true, Some(st("blocked")))]);
    assert!(r.status.is_empty(), "{r:?}");
    // 確認が済んで作業に戻った
    let r = w.apply(vec![term("t1", &name, true, Some(st("working")))]);
    for (n, s) in &r.status {
        let id = launch::epic_id_of_agent(n).unwrap();
        epic_status(&board, &al, &mut blocked, id, s.as_ref()).unwrap();
    }
    assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Running);
}

/// 取りこぼした間に終わったエージェントは、終わり方とともに返る（状態の報告も消える）
#[test]
fn ended_while_missed_keeps_the_reason() {
    let mut w = World::new();
    w.apply(vec![term("t1", "epic-1", true, Some(st("working")))]);
    let r = w.apply(vec![finished("t1", "epic-1", Some("holder_lost"), None)]);
    assert_eq!(r.status, vec![("epic-1".into(), None)]);
    let exit = AgentExit {
        code: None,
        reason: Some("holder_lost".into()),
    };
    assert_eq!(r.ended, vec![("epic-1".into(), Some(exit.clone()))]);
    let a = &w.agents["epic-1"];
    assert!(!a.live);
    assert_eq!(a.exit, Some(exit));
    // 終わったものを読み直しても、また終わったとは返さない
    let r = w.apply(vec![finished("t1", "epic-1", Some("holder_lost"), None)]);
    assert!(r.ended.is_empty() && r.status.is_empty(), "{r:?}");
}

/// 一覧から消えた（実行基盤が忘れた）エージェントは、理由の分からない終わり方として返る
#[test]
fn vanished_agents_end_without_a_reason() {
    let mut w = World::new();
    w.apply(vec![term("t1", "epic-1", true, Some(st("idle")))]);
    let r = w.apply(vec![]);
    assert_eq!(r.status, vec![("epic-1".into(), None)]);
    assert_eq!(r.ended, vec![("epic-1".into(), Some(AgentExit::default()))]);
    assert_eq!(
        AgentEnd::of(w.agents["epic-1"].exit.as_ref()),
        AgentEnd::Unknown
    );
}

/// 同じ名前の古い（終わった）端末は、動いている新しい端末を上書きしない
#[test]
fn an_old_finished_terminal_does_not_hide_the_new_one() {
    let mut w = World::new();
    w.apply(vec![term("t2", "epic-1", true, Some(st("working")))]);
    let r = w.apply(vec![
        finished("t1", "epic-1", Some("exited"), Some(0)),
        term("t2", "epic-1", true, Some(st("working"))),
    ]);
    assert!(r.status.is_empty() && r.ended.is_empty(), "{r:?}");
    let a = &w.agents["epic-1"];
    assert!(a.live && a.address == "t2" && a.exit.is_none());
}

/// 画面の確認から作った「確認待ち」は一覧に載らないので、一覧の状態が確認の前のままなら残す。
/// claude が新しく報告していれば、その報告に任せる
#[test]
fn screen_prompts_survive_a_resync() {
    let mut w = World::new();
    w.apply(vec![term("t1", "epic-1", true, Some(st("idle")))]);
    let screen = Status {
        state: "blocked".into(),
        kind: Some(SCREEN_PROMPT_KIND.into()),
        msg: Some("確認".into()),
        app: None,
    };
    w.agents.get_mut("epic-1").unwrap().status = Some(screen.clone());
    w.screen.insert("epic-1".into(), Some(st("idle")));
    let r = w.apply(vec![term("t1", "epic-1", true, Some(st("idle")))]);
    assert!(r.status.is_empty(), "{r:?}");
    assert_eq!(w.agents["epic-1"].status, Some(screen));
    assert!(w.screen.contains_key("epic-1"));
    // claude が作業中を報告していた
    let r = w.apply(vec![term("t1", "epic-1", true, Some(st("working")))]);
    assert_eq!(r.status, vec![("epic-1".into(), Some(st("working")))]);
    assert!(!w.screen.contains_key("epic-1"));
}

/// 終わり方の分類と、失敗の理由の文。「エージェントだけが終わった」と「実行基盤ごと無くなった」を分ける
#[test]
fn failure_reasons_follow_how_the_agent_ended() {
    let exit = |reason: Option<&str>, code: Option<i32>| AgentExit {
        code,
        reason: reason.map(str::to_string),
    };
    let cases = [
        (
            Some("exited"),
            Some(1),
            AgentEnd::Exited,
            "エージェントだけが終了",
        ),
        (Some("killed"), None, AgentEnd::Killed, "止められました"),
        (Some("holder_lost"), None, AgentEnd::RuntimeGone, "holder"),
        (
            Some("stopped_by_restart"),
            None,
            AgentEnd::RuntimeGone,
            "起動し直した",
        ),
        (
            Some("server_stop"),
            None,
            AgentEnd::RuntimeGone,
            "実行基盤が止められた",
        ),
        (
            Some("host_shutdown"),
            None,
            AgentEnd::RuntimeGone,
            "機械が終了",
        ),
        (
            Some("something_new"),
            None,
            AgentEnd::Unknown,
            "理由 something_new",
        ),
        (None, None, AgentEnd::Unknown, "分かりません"),
    ];
    for (reason, code, kind, says) in cases {
        let e = exit(reason, code);
        assert_eq!(AgentEnd::of(Some(&e)), kind, "{reason:?}");
        let text = agent_end_failure(Some(&e));
        assert!(text.contains(says), "{reason:?}: {text}");
        assert_eq!(
            text.contains("実行基盤ごと止まった"),
            kind == AgentEnd::RuntimeGone,
            "{text}"
        );
    }
    assert!(agent_end_failure(Some(&exit(Some("exited"), Some(1)))).contains("終了コード 1"));
    // 終わり方の記録が無い（前のバージョンの ccc2 の状態など）
    assert_eq!(AgentEnd::of(None), AgentEnd::Unknown);
    assert!(agent_end_failure(None).contains("分かりません"));
}

/// 失敗の理由の文は Epic の「失敗」のやり取りとして残り、Epic の失敗の理由（やり直しの説明にも使う）になる
#[test]
fn the_failure_text_becomes_the_epic_failure_reason() {
    let board = Board::open_in_memory().unwrap();
    let e = board.create_epic(&NewEpic::new("e", "g")).unwrap();
    board.set_epic_state(e.id, EpicState::Failed).unwrap();
    let why = agent_end_failure(Some(&AgentExit {
        code: None,
        reason: Some("holder_lost".into()),
    }));
    board
        .add_message(&ccc_msg(Some(e.id), MessageKind::Failure, why.clone()))
        .unwrap();
    assert_eq!(board.failure_reason(e.id).unwrap(), Some(why));
}
