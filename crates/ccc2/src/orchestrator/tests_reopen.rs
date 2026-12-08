//! 閉じた・失敗した Epic を開き直す／やり直すとき、前の回の Epic Agent の端末がまだ動いていた場合
//! （oute の Epic #69 で起きた name_taken）の扱いを確かめる。
//!
//! 実行基盤（端末）は使わず、start_epic が実行基盤から受け取る端末の情報（TerminalInfo）を作って、
//! start_epic と watch_epics が使う判断（previous_terminal・adopt_live_agent・needs_change）と、
//! Task Board・変更スタックへの書き込みを本物の経路（MCP の道具・git の worktree）で確かめる。

use super::epics::{Previous, adopt_live_agent, needs_change, previous_terminal};
use super::*;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Env {
    _t: tempfile::TempDir,
    db: std::path::PathBuf,
    board: Board,
    paths: Paths,
    epic: Epic,
}

/// リポジトリと、worktree を用意して動かし始めた Epic（Epic Agent は epic-N）。
fn setup() -> Env {
    let t = tempfile::tempdir().unwrap();
    let tmp = std::fs::canonicalize(t.path()).unwrap();
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let paths = Paths {
        dir: tmp.join("acct"),
    };
    let db = tmp.join("board.db");
    let board = Board::open(&db).unwrap();
    let e = board
        .create_epic(&NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new("開き直し", "g")
        })
        .unwrap();
    stack::assign_worktree(&board, &paths, &e, None).unwrap();
    board.set_epic_agent(e.id, Some(&e.agent_name())).unwrap();
    board.set_epic_state(e.id, EpicState::Running).unwrap();
    let epic = board.get_epic(e.id).unwrap();
    Env {
        _t: t,
        db,
        board,
        paths,
        epic,
    }
}

/// MCP の道具を本物の経路で呼ぶ。エラーなら Err(本文)。
fn call(
    env: &Env,
    role: ccc2_mcp::Role,
    name: &str,
    args: serde_json::Value,
) -> Result<String, String> {
    let s = ccc2_mcp::Server {
        board: Board::open(&env.db).unwrap(),
        role,
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: None,
    };
    let r = s
        .handle(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}
        }))
        .unwrap();
    let text = r["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if r["result"]["isError"].as_bool().unwrap_or(false) {
        Err(text)
    } else {
        Ok(text)
    }
}

fn worker(env: &Env) -> ccc2_mcp::Role {
    ccc2_mcp::Role::Worker {
        epic_id: env.epic.id,
    }
}

/// 実行基盤が返す、動いている前の回の端末。
fn live_terminal(name: &str, cwd: &str) -> TerminalInfo {
    TerminalInfo {
        address: "t-1".into(),
        name: Some(name.into()),
        state: "live".into(),
        cwd: Some(cwd.into()),
        ..Default::default()
    }
}

fn outbox_for(board: &Board, name: &str) -> Vec<String> {
    board
        .pending_outbox()
        .unwrap()
        .into_iter()
        .filter(|i| i.target == name)
        .map(|i| i.text)
        .collect()
}

#[test]
fn previous_terminal_is_adopted_only_when_live_in_the_same_dir() {
    let env = setup();
    let dir = env.epic.effective_dir();
    let name = env.epic.agent_name();
    assert_eq!(previous_terminal(None, dir), Previous::None);
    let mut done = live_terminal(&name, dir);
    done.state = "finished".into();
    assert_eq!(previous_terminal(Some(&done), dir), Previous::None);
    assert_eq!(
        previous_terminal(Some(&live_terminal(&name, dir)), dir),
        Previous::Adopt
    );
    // 作業ディレクトリが分からなければ引き継ぐ（同じ名前は同じ Epic の Epic Agent）
    let mut unknown = live_terminal(&name, dir);
    unknown.cwd = None;
    assert_eq!(previous_terminal(Some(&unknown), dir), Previous::Adopt);
    // worktree を作り直したなどで別の場所なら、止めてから新しく起動する
    assert_eq!(
        previous_terminal(Some(&live_terminal(&name, "/gone/epic-1")), dir),
        Previous::Replace
    );
}

/// 完了条件 2: 閉じた Epic を開き直したとき、前の端末が残っていても Epic Agent が動き、「失敗」にならない。
#[test]
fn reopened_epic_adopts_the_previous_agent_still_running() {
    let env = setup();
    let id = env.epic.id;
    let name = env.epic.agent_name();
    call(
        &env,
        worker(&env),
        "report_done",
        serde_json::json!({"summary": "s", "criteria": []}),
    )
    .unwrap();
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_close",
        serde_json::json!({"epic_id": id}),
    )
    .unwrap();
    // 閉じてから片付けるまでの猶予の間に開き直す（前の端末はまだ動いている）
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_reopen",
        serde_json::json!({"epic_id": id, "reason": "続きをやる"}),
    )
    .unwrap();
    let e = env.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Pending);
    assert_eq!(e.agent, None, "開き直すと Epic Agent の名前は外れる");

    // start_epic の判断: 同じ作業ディレクトリで動いている前の端末は引き継ぐ（新しく作らないので name_taken にならない）
    let prev = live_terminal(&name, e.effective_dir());
    assert_eq!(
        previous_terminal(Some(&prev), e.effective_dir()),
        Previous::Adopt
    );
    adopt_live_agent(&env.board, &env.paths, &e, &name).unwrap();

    let e = env.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Running, "「失敗」ではなく実行中");
    assert_eq!(
        e.agent.as_deref(),
        Some(name.as_str()),
        "見張りの対象になる"
    );
    // 開き直しの指示は、前の会話を続けている Epic Agent にそのまま届く
    let out = outbox_for(&env.board, &name);
    assert!(
        out.iter()
            .any(|t| t.contains("開き直しました") && t.contains("続きをやる")),
        "{out:?}"
    );
    let msgs = env.board.messages_for_epic(id).unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.body.contains("新しく起動せずに引き継ぎました")),
        "やり取りに引き継いだことが残る"
    );
    assert!(
        !msgs.iter().any(|m| m.kind == MessageKind::Failure),
        "起動の失敗は記録しない"
    );
}

/// 完了条件 3: 失敗した Epic をやり直すときも、前の端末が残っていれば引き継いで動かす。
/// やり直しの説明（ふだんは起動時の入力で渡す）は送信待ちに入れて届ける。
#[test]
fn retried_epic_adopts_the_previous_agent_and_gets_the_retry_note() {
    let env = setup();
    let id = env.epic.id;
    let name = env.epic.agent_name();
    // report_failed の後も Epic Agent の端末は動いている
    call(
        &env,
        worker(&env),
        "report_failed",
        serde_json::json!({"reason": "行き詰まった"}),
    )
    .unwrap();
    assert_eq!(env.board.get_epic(id).unwrap().state, EpicState::Failed);
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_retry",
        serde_json::json!({"epic_id": id, "reason": "方針を変えて続ける"}),
    )
    .unwrap();
    let e = env.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Pending);
    assert!(e.retry_brief.is_some());

    assert_eq!(
        previous_terminal(
            Some(&live_terminal(&name, e.effective_dir())),
            e.effective_dir()
        ),
        Previous::Adopt
    );
    adopt_live_agent(&env.board, &env.paths, &e, &name).unwrap();

    let e = env.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Running);
    assert_eq!(e.agent.as_deref(), Some(name.as_str()));
    assert!(e.retry_brief.is_none(), "渡したやり直しの説明は消す");
    let out = outbox_for(&env.board, &name);
    assert!(
        out.iter()
            .any(|t| t.contains("まず止まった箇所を調べる") && t.contains("方針を変えて続ける")),
        "{out:?}"
    );
}

/// 完了条件 6: 起動に失敗した扱い（Epic Agent の名前が外れたまま「失敗」）の後で、前の回の Epic Agent が
/// 完了を報告し、閉じられた Epic も、変更がコミットされて Change が積まれる。
#[test]
fn epic_closed_after_a_failed_start_still_stacks_its_change() {
    let env = setup();
    let id = env.epic.id;
    call(
        &env,
        worker(&env),
        "report_done",
        serde_json::json!({"summary": "s", "criteria": []}),
    )
    .unwrap();
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_close",
        serde_json::json!({"epic_id": id}),
    )
    .unwrap();
    // 1 回目の成果は積んでおく（ふだんの経路）
    let e = env.board.get_epic(id).unwrap();
    assert!(needs_change(&e));
    env.board.set_change_registered(id, true).unwrap();
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_reopen",
        serde_json::json!({"epic_id": id, "reason": "続き"}),
    )
    .unwrap();
    // 前の版の start_epic: name_taken で「失敗」にし、Epic Agent の名前は外れたまま
    env.board.set_epic_state(id, EpicState::Failed).unwrap();
    assert_eq!(env.board.get_epic(id).unwrap().agent, None);
    // 動いていた前の Epic Agent が手を入れ（コミットしない）、完了を報告し、Main session が閉じる
    let wd = env.epic.workdir.clone().unwrap();
    std::fs::write(Path::new(&wd).join("a.txt"), "1\n2\n").unwrap();
    call(
        &env,
        worker(&env),
        "report_done",
        serde_json::json!({"summary": "s2", "criteria": []}),
    )
    .unwrap();
    call(
        &env,
        ccc2_mcp::Role::Main,
        "epic_close",
        serde_json::json!({"epic_id": id}),
    )
    .unwrap();

    let e = env.board.get_epic(id).unwrap();
    assert_eq!(e.state, EpicState::Done);
    assert_eq!(e.agent, None);
    // watch_epics は Epic Agent の名前が無くても積む対象にする（前の版は名前が無いと飛ばしていた）
    assert!(needs_change(&e), "名前が無くても積む");
    let before = env.board.list_changes().unwrap().len();
    stack::register_change(&env.board, &e).unwrap().unwrap();
    assert_eq!(env.board.list_changes().unwrap().len(), before + 1);
    assert_eq!(
        git(Path::new(&wd), &["status", "--porcelain"]),
        "",
        "コミットされた"
    );
    assert!(git(Path::new(&wd), &["show", "HEAD:a.txt"]).contains('2'));
    // 積んだら二度は積まない
    env.board.set_change_registered(id, true).unwrap();
    assert!(!needs_change(&env.board.get_epic(id).unwrap()));
}

/// 名前の無い閉じた Epic でも、worktree が片付いていれば積む対象にしない（積めないと知らせ続けないため）。
#[test]
fn agentless_epic_without_worktree_is_not_stacked() {
    let env = setup();
    let id = env.epic.id;
    env.board.set_epic_agent(id, None).unwrap();
    env.board.set_epic_state(id, EpicState::Done).unwrap();
    assert!(needs_change(&env.board.get_epic(id).unwrap()));
    std::fs::remove_dir_all(env.epic.workdir.as_deref().unwrap()).unwrap();
    assert!(!needs_change(&env.board.get_epic(id).unwrap()));
}
