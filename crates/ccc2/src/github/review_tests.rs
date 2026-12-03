//! 他の人の PR のレビュー用の Epic の試験（偽物の GitHub: 録画した応答と、手元のリポジトリを PR の元にした偽の fetch）。
//! 実際の GitHub には触らない。

use super::tests::{FakeGh, FakePush, NoRelogin, NoSecrets, TOKEN};
use super::*;
use ccc2_board::pr_review::pr_ref;
use ccc2_github::http::{Method, Recorded, Response};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const BASE: &str = "https://api.github.com/repos/example-org/example-repo";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit_file(dir: &Path, text: &str, msg: &str) -> String {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.rs"), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--no-gpg-sign", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

fn lines(edit: &[(usize, &str)]) -> String {
    (1..=20)
        .map(|i| {
            edit.iter()
                .find(|(n, _)| *n == i)
                .map(|(_, t)| t.to_string())
                .unwrap_or_else(|| format!("line {i}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

struct Env2 {
    hub: Hub,
    rec: Arc<Recorded>,
    remote: PathBuf,
    proj: PathBuf,
    paths: crate::config::Paths,
    epic: i64,
    pid: i64,
    _t: tempfile::TempDir,
}

fn pr_json(head: &str) -> String {
    json!({
        "number": 12, "state": "open", "merged": false, "draft": false,
        "title": "Add retry", "body": "再試行を足します（架空の PR）",
        "html_url": "https://github.com/example-org/example-repo/pull/12",
        "head": {"ref": "feat", "sha": head, "label": "example-user:feat"},
        "base": {"ref": "main"},
        "user": {"login": "example-user"},
    })
    .to_string()
}

/// 偽物の GitHub が返す、PR の読み（pull・reviews・issue comments）の応答を足す。
fn pr_read(rec: &Recorded, head: &str) {
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/12"),
        Response::json(200, &pr_json(head), &[]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/12/reviews?per_page=100"),
        Response::json(
            200,
            r#"[{"id":1,"user":{"login":"other-reviewer"},"state":"COMMENTED","body":"見ました","submitted_at":""}]"#,
            &[],
        ),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/issues/12/comments?per_page=100"),
        Response::json(200, "[]", &[]),
    );
}

fn pull_only(rec: &Recorded, head: &str) {
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/12"),
        Response::json(200, &pr_json(head), &[]),
    );
}

fn setup() -> (Env2, String, String, String) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    // 偽物の GitHub のリポジトリ（PR の先頭は refs/pull/12/head）
    let remote = root.join("remote");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    let a = commit_file(&remote, &lines(&[]), "A");
    git(&remote, &["checkout", "-q", "-b", "feat"]);
    let b = commit_file(&remote, &lines(&[(5, "LINE 5"), (15, "LINE 15")]), "B");
    git(&remote, &["checkout", "-q", "main"]);
    std::fs::write(remote.join("README"), "x\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "--no-gpg-sign", "-m", "C"]);
    let c = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/12/head", &b]);
    // Project（手元の clone）
    let proj = root.join("proj");
    git(&root, &["clone", "-q", remote.to_str().unwrap(), "proj"]);
    let board = Board::open(&root.join("board.db")).unwrap();
    let p = board
        .create_project(&NewProject {
            name: "p".into(),
            dir: proj.display().to_string(),
            ..Default::default()
        })
        .unwrap();
    board
        .set_project_github(
            p.id,
            &GithubSettings {
                enabled: true,
                review_prs: true,
                repo: "example-org/example-repo".into(),
                interval_sec: 30,
                ..Default::default()
            },
        )
        .unwrap();
    let e = board
        .create_epic(&NewEpic {
            project_id: Some(p.id),
            cwd: proj.display().to_string(),
            review_pr: Some(12),
            ..NewEpic::new("PR #12 のレビュー", "動作確認とレビュー")
        })
        .unwrap();
    let rec = Arc::new(Recorded::new());
    let push = Arc::new(FakePush::default());
    *push.remote.lock().unwrap() = Some(remote.clone());
    let env = Env {
        transport: rec.clone(),
        exec: Arc::new(FakeGh {
            calls: Mutex::new(0),
            fail: false,
        }),
        secrets: Arc::new(NoSecrets),
        var: Arc::new(|_: &str| None),
        pusher: push,
        relogin: Arc::new(NoRelogin),
        uploader: Arc::new(ccc2_github::assets::HiddenRef),
        gap_ms: 0,
    };
    let hub = Hub::new(board, GithubAccount::default(), env, Default::default());
    let paths = crate::config::Paths {
        dir: root.join("acct"),
    };
    (
        Env2 {
            hub,
            rec,
            remote,
            proj,
            paths,
            epic: e.id,
            pid: p.id,
            _t: t,
        },
        a,
        b,
        c,
    )
}

fn tool(env: &Env2, name: &str, args: Value) -> Result<String, String> {
    ccc2_mcp::pr_review::call(&env.hub.board, env.epic, name, &args).unwrap()
}

/// PR の先頭を進める（作者の push）。
fn advance(env: &Env2, edit: &[(usize, &str)], msg: &str) -> String {
    git(&env.remote, &["checkout", "-q", "feat"]);
    let sha = commit_file(&env.remote, &lines(edit), msg);
    git(&env.remote, &["checkout", "-q", "main"]);
    git(&env.remote, &["update-ref", "refs/pull/12/head", &sha]);
    sha
}

fn agent_inbox(env: &Env2) -> Vec<String> {
    env.hub
        .board
        .pending_outbox()
        .unwrap()
        .into_iter()
        .filter(|o| o.target == format!("epic-{}", env.epic))
        .map(|o| o.text)
        .collect()
}

fn main_messages(env: &Env2) -> Vec<String> {
    env.hub
        .board
        .messages_after(0, 10_000)
        .unwrap()
        .into_iter()
        .filter(|m| m.epic_id.is_none())
        .map(|m| m.body)
        .collect()
}

fn worktree_head(env: &Env2) -> String {
    let e = env.hub.board.get_epic(env.epic).unwrap();
    git(
        Path::new(e.workdir.as_deref().unwrap()),
        &["rev-parse", "HEAD"],
    )
}

#[test]
fn a_review_epic_fetches_drafts_follows_the_head_and_sends_only_after_approval() {
    let (mut env, a, b, c) = setup();
    let now = 1_000_000_000;
    // 取り込む前は起動しない
    assert!(env.hub.board.ready_epics().unwrap().is_empty());

    // ① 取り込み: refs/ccc/pr/12/{head,base} と merge-base
    pr_read(&env.rec, &b);
    env.hub.tick(now);
    let t = env.hub.board.pr_review_target(env.epic).unwrap().unwrap();
    assert_eq!(t.state, FetchState::Ready, "{:?}", t.error);
    assert_eq!(t.data.head_sha, b);
    assert_eq!(t.data.base_sha, c);
    assert_eq!(t.data.merge_base, a);
    assert_eq!(t.data.author, "example-user");
    assert_eq!(git(&env.proj, &["rev-parse", &pr_ref(12, "head")]), b);
    // ブランチは作らない（フィーチャーブランチの木に入れない）
    assert!(!git(&env.proj, &["branch", "-a"]).contains("pr"));
    assert_eq!(
        env.hub
            .board
            .ready_epics()
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        vec![env.epic]
    );

    // ② worktree: 取り込んだ先頭で detached HEAD。Epic のブランチは無い
    let epic = env.hub.board.get_epic(env.epic).unwrap();
    let project = env.hub.board.get_project(env.pid).unwrap();
    crate::stack::assign_review_worktree(&env.hub.board, &env.paths, &epic, Some(&project), &t)
        .unwrap();
    let epic = env.hub.board.get_epic(env.epic).unwrap();
    assert_eq!(epic.branch, None);
    assert_eq!(worktree_head(&env), b);
    let wd = PathBuf::from(epic.workdir.unwrap());
    assert!(git(&wd, &["status", "--porcelain", "-b"]).contains("HEAD (no branch)"));

    // ③ 下書き（Epic Agent の道具）
    let info = tool(&env, "pr_review_info", json!({})).unwrap();
    assert!(info.contains("src/a.rs（+2 −2）"), "{info}");
    assert!(info.contains("other-reviewer"), "{info}");
    let err = tool(
        &env,
        "pr_review_comment",
        json!({"path": "src/a.rs", "line": 11, "body": "x"}),
    )
    .unwrap_err();
    assert!(err.contains("差分の外"), "{err}");
    let r = tool(
        &env,
        "pr_review_comment",
        json!({"path": "src/a.rs", "line": 5, "body": "定数にしませんか\n```suggestion\nconst LINE5: &str = \"LINE 5\";\n```"}),
    )
    .unwrap();
    assert!(r.contains("src/a.rs:5"), "{r}");
    let c15 = tool(
        &env,
        "pr_review_comment",
        json!({"path": "src/a.rs", "line": 15, "body": "ここは要りますか"}),
    )
    .unwrap();
    let c15_id: i64 = c15
        .split('#')
        .nth(1)
        .and_then(|s| s.split('（').next())
        .unwrap()
        .parse()
        .unwrap();
    tool(
        &env,
        "pr_review_summary",
        json!({"body": "おおむね良いです", "event": "request_changes", "verification": "- ✔ cargo test 通過\n- ✘ 実ネットワークは試していない"}),
    )
    .unwrap();
    // 承認していなければ送らない
    env.hub.tick(now + 1_000);
    assert_eq!(env.rec.writes(), 0);

    // ④ 下書きの後に先頭が進んだ → 自動で取り込み直し・worktree を進め・Agent に知らせる
    let d_sha = advance(&env, &[(5, "LINE 5"), (15, "LINE 15"), (8, "LINE 8")], "D");
    pull_only(&env.rec, &d_sha); // polling
    pr_read(&env.rec, &d_sha); // 取り込み直し
    env.hub.tick(now + 31_000);
    let t = env.hub.board.pr_review_target(env.epic).unwrap().unwrap();
    assert_eq!(t.data.head_sha, d_sha);
    assert_eq!(worktree_head(&env), d_sha);
    let inbox = agent_inbox(&env);
    assert_eq!(inbox.len(), 1);
    assert!(
        inbox[0].contains(&format!("git diff {b}..{d_sha}")),
        "{}",
        inbox[0]
    );
    // 古い先頭の下書きは承認できない
    let err = env.hub.board.approve_review_draft(env.epic).unwrap_err();
    assert!(err.to_string().contains("見直し"), "{err}");
    // Agent の見直し: 要らなくなったコメントを消し、新しい指摘を足し、変化を書いて版を進める
    tool(
        &env,
        "pr_review_comment",
        json!({"id": c15_id, "delete": true}),
    )
    .unwrap();
    tool(
        &env,
        "pr_review_comment",
        json!({"path": "src/a.rs", "line": 8, "body": "8 行目も変わりました"}),
    )
    .unwrap();
    let err = tool(&env, "pr_review_summary", json!({})).unwrap_err();
    assert!(err.contains("changes"), "{err}");
    let r = tool(
        &env,
        "pr_review_summary",
        json!({"changes": "15 行目の指摘を消し、8 行目の指摘を足した"}),
    )
    .unwrap();
    assert!(r.contains("第 2 版"), "{r}");
    let draft = tool(&env, "pr_review_draft", json!({})).unwrap();
    assert!(
        draft.contains("第 1 版") && draft.contains("15 行目の指摘を消し"),
        "{draft}"
    );

    // ⑤ 人間が承認 → 送る直前に先頭がまた進んでいた → 送らずに取り込み直す
    env.hub.board.approve_review_draft(env.epic).unwrap();
    let e_sha = advance(
        &env,
        &[
            (5, "LINE 5"),
            (15, "LINE 15"),
            (8, "LINE 8"),
            (12, "LINE 12"),
        ],
        "E",
    );
    pull_only(&env.rec, &e_sha); // 送る直前の確かめ
    pr_read(&env.rec, &e_sha); // 取り込み直し
    env.hub.tick(now + 32_000);
    assert_eq!(env.rec.writes(), 0, "先頭が進んでいたら送らない");
    let d = env.hub.board.review_draft(env.epic).unwrap();
    assert_eq!(d.state, ReviewDraftState::Draft);
    assert!(d.is_stale(&e_sha));
    assert_eq!(worktree_head(&env), e_sha);
    assert!(
        main_messages(&env)
            .iter()
            .any(|m| m.contains("送る直前に PR の先頭が")),
        "{:?}",
        main_messages(&env)
    );
    assert_eq!(agent_inbox(&env).len(), 2);
    tool(
        &env,
        "pr_review_summary",
        json!({"changes": "12 行目の変更を確かめた（指摘なし）"}),
    )
    .unwrap();

    // ⑥ 承認して送る（1 つのレビュー。commit_id は下書きが見た先頭）
    env.hub.board.approve_review_draft(env.epic).unwrap();
    pull_only(&env.rec, &e_sha);
    env.rec.reply(
        Method::Post,
        &format!("{BASE}/pulls/12/reviews"),
        Response::json(
            200,
            r#"{"id":77,"html_url":"https://github.com/example-org/example-repo/pull/12#pullrequestreview-77"}"#,
            &[],
        ),
    );
    env.hub.tick(now + 33_000);
    assert_eq!(env.rec.writes(), 1);
    let sent = env
        .rec
        .sent()
        .into_iter()
        .find(|s| s.method == Method::Post)
        .unwrap();
    let body: Value = serde_json::from_str(sent.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["commit_id"], e_sha.as_str());
    assert_eq!(body["event"], "REQUEST_CHANGES");
    assert!(body["body"].as_str().unwrap().contains("## 動作確認"));
    let cs = body["comments"].as_array().unwrap();
    assert_eq!(cs.len(), 2);
    assert!(
        cs.iter()
            .all(|c| c["side"] == "RIGHT" && c["path"] == "src/a.rs")
    );
    let d = env.hub.board.review_draft(env.epic).unwrap();
    assert_eq!(d.state, ReviewDraftState::Sent);
    assert!(
        main_messages(&env).iter().any(|m| m
            .contains("レビュー（Request changes・行ごとのコメント 2 件")
            && m.contains("pullrequestreview-77")),
        "{:?}",
        main_messages(&env)
    );
    // トークンはどこにも書かれていない
    for m in env.hub.board.messages_after(0, 10_000).unwrap() {
        assert!(!m.body.contains(TOKEN));
    }
    // 送った後は書き直せず、もう送らない
    assert!(tool(&env, "pr_review_summary", json!({"body": "x"})).is_err());
    env.hub.tick(now + 100_000);
    assert_eq!(env.rec.writes(), 1);

    // ⑦ 閉じる: Change を作らず、worktree と refs/ccc/pr/12/* を消す
    env.hub
        .board
        .set_epic_state(env.epic, EpicState::Done)
        .unwrap();
    let epic = env.hub.board.get_epic(env.epic).unwrap();
    std::fs::write(wd.join("build-output.bin"), "生成物").unwrap();
    assert_eq!(
        crate::stack::register_change(&env.hub.board, &epic).unwrap(),
        None
    );
    let done = crate::stack::finish_review_epic(&env.hub.board, &epic).unwrap();
    assert_eq!(done.len(), 2, "{done:?}");
    assert!(!wd.exists());
    assert!(
        std::process::Command::new("git")
            .args(["rev-parse", "--verify", "-q", &pr_ref(12, "head")])
            .current_dir(&env.proj)
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );
    assert_eq!(
        env.hub
            .board
            .pr_review_target(env.epic)
            .unwrap()
            .unwrap()
            .state,
        FetchState::Cleaned
    );
    assert!(env.hub.board.list_changes().unwrap_or_default().is_empty());
}

#[test]
fn a_closed_pr_or_a_disabled_project_fails_the_fetch() {
    let (mut env, _, b, _) = setup();
    let closed = pr_json(&b).replace("\"open\"", "\"closed\"");
    env.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/12"),
        Response::json(200, &closed, &[]),
    );
    env.hub.tick(1);
    let t = env.hub.board.pr_review_target(env.epic).unwrap().unwrap();
    assert_eq!(t.state, FetchState::Failed);
    assert!(t.error.unwrap().contains("閉じられています"));
    assert_eq!(
        env.hub.board.get_epic(env.epic).unwrap().state,
        EpicState::Failed
    );
    assert_eq!(env.rec.writes(), 0);
}
