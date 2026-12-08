//! GitHub の PR 連携の道具の試験（道具は GitHub と話さない。Task Board の記録だけを読み書きする）。

use crate::{Role, Server};
use ccc2_board::github::{GH_CREATE, GH_REFRESH, GH_SEND};
use ccc2_board::*;
use serde_json::{Value, json};

fn server(board: Board, role: Role) -> Server {
    Server {
        board,
        role,
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: None,
    }
}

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

fn names(s: &Server) -> Vec<String> {
    let r = s
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .unwrap();
    r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

struct Setup {
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
    pid: i64,
    trunk: i64,
    feat: i64,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let b = Board::open(&path).unwrap();
    let p = b
        .create_project(&NewProject {
            name: "p".into(),
            dir: "/src/p".into(),
            ..Default::default()
        })
        .unwrap();
    let trunk = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: "/src/p".into(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let feat = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: "/src/p".into(),
            name: "feat/a".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    Setup {
        path,
        _dir: dir,
        pid: p.id,
        trunk: trunk.id,
        feat: feat.id,
    }
}

fn enable(b: &Board, pid: i64, f: impl FnOnce(&mut GithubSettings)) {
    let mut g = GithubSettings {
        enabled: true,
        ..Default::default()
    };
    f(&mut g);
    b.set_project_github(pid, &g).unwrap();
}

#[test]
fn main_tools_appear_only_when_enabled() {
    let s = setup();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    assert!(!names(&main).contains(&"pr_status".to_string()));
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(err && t.contains("入れていません"), "{t}");
    enable(&main.board, s.pid, |_| {});
    let n = names(&main);
    assert!(
        n.contains(&"pr_status".into())
            && n.contains(&"pr_refresh".into())
            && n.contains(&"pr_create".into())
            && n.contains(&"pr_draft_withdraw".into())
            && n.contains(&"pr_comments".into())
    );
}

#[test]
fn pr_create_places_a_draft_and_stacked_base_is_the_parent() {
    let s = setup();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    enable(&main.board, s.pid, |_| {});
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "feat/a", "title": "A", "body": "説明"}),
    );
    assert!(err && t.contains("PR の作成を入れていません"), "{t}");
    enable(&main.board, s.pid, |g| g.create_pr = true);
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "main", "title": "A", "body": ""}),
    );
    assert!(err, "{t}");
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "feat/a", "title": "A", "body": "説明"}),
    );
    assert!(!err, "{t}");
    assert!(t.contains("feat/a → main"), "{t}");
    let d = &main.board.list_pr_drafts(s.feat).unwrap()[0];
    assert_eq!(
        (d.kind, d.state, d.base.as_deref()),
        (DraftKind::Create, DraftState::Draft, Some("main"))
    );
    // 承認していないので、作る頼みは無い
    assert!(main.board.list_meta(GH_CREATE).unwrap().is_empty());
    // 子のブランチ: 親の PR が無ければ断り、あれば base は親
    let child = main
        .board
        .add_feature(&NewFeature {
            project_id: Some(s.pid),
            repo: "/src/p".into(),
            name: "feat/b".into(),
            parent_id: Some(s.feat),
            ..Default::default()
        })
        .unwrap();
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "feat/b", "title": "B", "body": ""}),
    );
    assert!(err && t.contains("先に feat/a の PR"), "{t}");
    main.board.set_feature_pr(s.feat, None, Some(19)).unwrap();
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "feat/b", "title": "B", "body": ""}),
    );
    assert!(!err && t.contains("feat/b → feat/a"), "{t}");
    assert_eq!(
        main.board.list_pr_drafts(child.id).unwrap()[0]
            .base
            .as_deref(),
        Some("feat/a")
    );
    let _ = s.trunk;
}

#[test]
fn pr_refresh_and_status() {
    let s = setup();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    enable(&main.board, s.pid, |_| {});
    let (err, _) = call(
        &main,
        "pr_refresh",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(err);
    main.board
        .set_feature_pr(
            s.feat,
            Some("https://github.com/example-org/example-repo/pull/19"),
            Some(19),
        )
        .unwrap();
    let (err, t) = call(
        &main,
        "pr_refresh",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(!err, "{t}");
    assert!(
        main.board
            .get_meta(&format!("{GH_REFRESH}{}", s.feat))
            .unwrap()
            .is_some()
    );
    main.board
        .set_meta(
            "github.source:default",
            r#"{"label":"使えます（OAuth app のトークン（gho_））"}"#,
        )
        .unwrap();
    main.board
        .sync_pr_threads(
            s.feat,
            &[ThreadIn {
                node_id: "T1".into(),
                path: "src/a.rs".into(),
                line: Some(1),
                resolved: false,
                outdated: false,
                can_reply: true,
                can_resolve: true,
                diff_hunk: String::new(),
                comments: json!([{"id": 1, "author": "r", "body": "x", "created_at": ""}]),
            }],
        )
        .unwrap();
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(!err, "{t}");
    assert!(
        t.contains("PR #19")
            && t.contains("未解決 1 件（新しい 1 件）")
            && t.contains("読み直しを待っています"),
        "{t}"
    );
    assert!(t.contains("default（使えます"), "{t}");
}

#[test]
fn worker_reads_threads_and_drafts_without_sending() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    enable(&b, s.pid, |g| g.replies = true);
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    let new = b
        .sync_pr_threads(
            s.feat,
            &[ThreadIn {
                node_id: "T1".into(),
                path: "src/chat.rs".into(),
                line: Some(120),
                resolved: false,
                outdated: true,
                can_reply: true,
                can_resolve: false,
                diff_hunk: "@@ -1 +1 @@\n-a\n+b".into(),
                comments: json!([{"id": 1001, "author": "reviewer", "body": "unwrap しないで", "created_at": "2026-11-26T00:00:00Z"}]),
            }],
        )
        .unwrap();
    let epic = b
        .create_epic(&NewEpic {
            project_id: Some(s.pid),
            base_branch: Some("feat/a".into()),
            review_fix: true,
            ..NewEpic::new("直す", "PR の指摘を直す")
        })
        .unwrap();
    b.set_epic_pr_threads(epic.id, &new).unwrap();
    let w = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: epic.id },
    );
    let n = names(&w);
    for t in [
        "pr_threads",
        "pr_reviews",
        "pr_reply_draft",
        "pr_comment_draft",
        "pr_drafts",
        "pr_draft_withdraw",
    ] {
        assert!(n.contains(&t.to_string()), "{t}");
    }
    let (err, t) = call(&w, "pr_threads", json!({}));
    assert!(!err, "{t}");
    assert!(
        t.contains("src/chat.rs:120（古くなった）")
            && t.contains("[対象]")
            && t.contains("unwrap しないで"),
        "{t}"
    );
    let tid = new[0];
    let (err, t) = call(
        &w,
        "pr_reply_draft",
        json!({"thread": tid, "body": "直しました（abc）", "resolve": true}),
    );
    assert!(!err, "{t}");
    assert!(t.contains("解決は送りません"), "{t}");
    let (err, _) = call(&w, "pr_reply_draft", json!({"thread": 999, "body": "x"}));
    assert!(err);
    let (err, _) = call(&w, "pr_comment_draft", json!({"body": "まとめ"}));
    assert!(!err);
    let drafts = w.board.list_pr_drafts(s.feat).unwrap();
    assert_eq!(drafts.len(), 2);
    assert!(drafts.iter().all(|d| d.state == DraftState::Draft));
    // 送る頼みは画面の承認だけが置く
    assert!(w.board.list_meta(GH_SEND).unwrap().is_empty());
    // 承認・送信の道具は無い
    assert!(
        !n.iter()
            .any(|x| x.contains("approve") || x.contains("send"))
    );
    let (err, t) = call(&w, "pr_drafts", json!({}));
    assert!(!err && t.contains("下書き"), "{t}");

    // review_fix でない Epic には出さない
    let other = b.create_epic(&NewEpic::new("x", "y")).unwrap();
    let w2 = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: other.id },
    );
    assert!(!names(&w2).contains(&"pr_threads".to_string()));
    let (err, _) = call(&w2, "pr_threads", json!({}));
    assert!(err);
}

#[test]
fn epic_create_pr_threads_needs_review_fix() {
    let s = setup();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (err, t) = call(
        &main,
        "epic_create",
        json!({"project": "p", "title": "t", "goal": "g", "criteria": ["c"], "pr_threads": [1]}),
    );
    assert!(err && t.contains("review_fix"), "{t}");
}

#[test]
fn pr_status_and_pr_reviews_show_verdicts_even_without_threads() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    enable(&b, s.pid, |_| {});
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    // 例は架空のもの: 本文だけの承認と、本文だけの変更の求め（行のスレッドは無い）
    b.save_pr_read(&PrRead {
        feature_id: s.feat,
        repo: "example-org/example-repo".into(),
        number: 19,
        state: "open".into(),
        read_at: Some(now_ms()),
        reviews: json!([
            {"id": 1, "author": "alice", "state": "COMMENTED", "body": "", "submitted_at": "2026-11-26T00:00:00Z"},
            {"id": 2, "author": "alice", "state": "APPROVED", "body": "LGTM", "submitted_at": "2026-11-27T00:00:00Z"},
            {"id": 3, "author": "bob", "state": "CHANGES_REQUESTED", "body": "名前を変えてください\n理由は…", "submitted_at": "2026-11-28T00:00:00Z"}
        ]),
        ..Default::default()
    })
    .unwrap();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(!err, "{t}");
    assert!(
        t.contains("判定: alice 承認・bob 変更を求める・未解決 0 件")
            && t.contains("- alice 承認（2026-11-27T00:00:00Z）: LGTM")
            && t.contains("- bob 変更を求める（2026-11-28T00:00:00Z）: 名前を変えてください"),
        "{t}"
    );
    let (err, t) = call(&main, "feature_list", json!({"project": "p"}));
    assert!(
        !err && t.contains("PR #19（判定: alice 承認・bob 変更を求める）"),
        "{t}"
    );
    let epic = b
        .create_epic(&NewEpic {
            project_id: Some(s.pid),
            base_branch: Some("feat/a".into()),
            review_fix: true,
            ..NewEpic::new("直す", "PR の指摘を直す")
        })
        .unwrap();
    let w = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: epic.id },
    );
    let (err, t) = call(&w, "pr_reviews", json!({}));
    assert!(!err, "{t}");
    assert!(
        t.contains("## 人ごとの最新の判定\n- alice [承認]\n- bob [変更を求める]")
            && t.contains(
                "- bob [変更を求める]（2026-11-28T00:00:00Z）: 名前を変えてください\n  理由は…"
            ),
        "{t}"
    );
}

#[test]
fn pr_status_shows_body_only_comment_reviews_issue_comments_and_pending() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    enable(&b, s.pid, |_| {});
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    // 例は架空のもの: 承認の後の本文だけのコメント（人ごとの最新の判定には出ない）・会話欄のコメント・書きかけ
    b.save_pr_read(&PrRead {
        feature_id: s.feat,
        repo: "example-org/example-repo".into(),
        number: 19,
        state: "open".into(),
        read_at: Some(now_ms()),
        reviews: json!([
            {"id": 10, "author": "alice", "state": "APPROVED", "body": "", "submitted_at": "2026-11-27T00:00:00Z"},
            {"id": 11, "author": "alice", "state": "COMMENTED", "body": "前のバージョンの説明が残っています", "submitted_at": "2026-11-28T00:00:00Z"},
            {"id": 12, "author": "alice", "state": "COMMENTED", "body": "ここも直してください", "submitted_at": "2026-11-29T00:00:00Z"},
            {"id": 13, "author": "carol", "state": "PENDING", "body": "書きかけ", "submitted_at": ""}
        ]),
        reviews_seen: 11,
        comments: json!([
            {"id": 501, "author": "bob", "body": "これは意図した動きですか？", "created_at": "2026-12-01T00:00:00Z"}
        ]),
        ..Default::default()
    })
    .unwrap();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(!err, "{t}");
    assert!(
        t.contains("判定: alice 承認")
            && t.contains("・会話欄のコメント 1 件（新しい 1 件）・本文だけのレビュー 2 件（新しい 1 件）")
            && t.contains("・⚠ 送っていない書きかけのレビュー 1 件（carol。")
            && t.contains("- 新しい会話欄のコメント bob（2026-12-01T00:00:00Z）[質問らしい（返事が要りそう）]: これは意図した動きですか？")
            && t.contains("- 新しい本文だけのレビュー alice（2026-11-29T00:00:00Z）[直す指摘らしい]: ここも直してください")
            && !t.contains("新しい本文だけのレビュー alice（2026-11-28"),
        "{t}"
    );
    // 知らせた位置を進めると「新しい」は 0 になり、要点の行も出ない
    b.mark_pr_comments_seen(s.feat).unwrap();
    let r = b.pr_read(s.feat).unwrap().unwrap();
    assert_eq!((r.comments_seen, r.reviews_seen), (501, 12));
    let (_, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(
        t.contains(
            "・会話欄のコメント 1 件（新しい 0 件）・本文だけのレビュー 2 件（新しい 0 件）"
        ) && !t.contains("新しい本文だけのレビュー")
            && !t.contains("新しい会話欄のコメント"),
        "{t}"
    );
    let epic = b
        .create_epic(&NewEpic {
            project_id: Some(s.pid),
            base_branch: Some("feat/a".into()),
            review_fix: true,
            ..NewEpic::new("直す", "PR の指摘を直す")
        })
        .unwrap();
    let w = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: epic.id },
    );
    let (err, t) = call(&w, "pr_reviews", json!({}));
    assert!(!err, "{t}");
    assert!(
        t.contains(
            "- alice [コメント・直す指摘らしい]（2026-11-29T00:00:00Z）: ここも直してください"
        ) && t.contains("- ⚠ 送っていない書きかけのレビュー 1 件（carol。"),
        "{t}"
    );
}

#[test]
fn pr_status_and_feature_list_show_github_head_and_conflict() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    enable(&b, s.pid, |_| {});
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    let mut r = PrRead {
        feature_id: s.feat,
        repo: "example-org/example-repo".into(),
        number: 19,
        state: "open".into(),
        read_at: Some(now_ms()),
        head_sha: "def4567890abcdef".into(),
        prev_head_sha: Some("abc1234567aaaa".into()),
        head_seen_at: Some(now_ms()),
        force_pushed: Some(true),
        mergeable_state: "dirty".into(),
        conflict: Some(true),
        ..Default::default()
    };
    b.save_pr_read(&r).unwrap();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(!err, "{t}");
    assert!(
        t.contains("GitHub 上の先頭 def4567890（手元との関係は分かりません（手元のリポジトリを読めません）。")
            && t.contains("abc1234567 から変わった・force push）・衝突あり"),
        "{t}"
    );
    let (err, t) = call(&main, "feature_list", json!({"project": "p"}));
    assert!(
        !err && t.contains("（GitHub 上の先頭 def4567890（") && t.contains("・衝突あり）"),
        "{t}"
    );
    // GitHub が計算中なら前の値を添える
    r.mergeable_state = "unknown".into();
    b.save_pr_read(&r).unwrap();
    let (_, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(t.contains("衝突: GitHub が計算中（前回は衝突あり）"), "{t}");
}

#[test]
fn head_relation_tells_same_ahead_behind_and_diverged() {
    use crate::github::{HeadRelation, head_relation};
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let git = |args: &[&str]| -> String {
        let o = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(d)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "--allow-empty", "-q", "-m", "a"]);
    let a = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "-b", "feat/a"]);
    git(&["commit", "--allow-empty", "-q", "-m", "b"]);
    let b = git(&["rev-parse", "HEAD"]);
    assert_eq!(head_relation(d, "feat/a", &b).1, HeadRelation::Same);
    // 手元が先（GitHub は a のまま）
    assert_eq!(head_relation(d, "feat/a", &a).1, HeadRelation::LocalAhead);
    // GitHub が先（手元は a に戻した）・食い違い（手元で別のコミット）
    git(&["checkout", "-q", "main"]);
    git(&["branch", "-q", "-f", "feat/a", &a]);
    assert_eq!(head_relation(d, "feat/a", &b).1, HeadRelation::RemoteAhead);
    git(&["checkout", "-q", "feat/a"]);
    git(&["commit", "--allow-empty", "-q", "-m", "c"]);
    assert_eq!(head_relation(d, "feat/a", &b).1, HeadRelation::Diverged);
    assert!(head_relation(d, "feat/a", &b).1.needs_push());
    // 手元に無いコミット・手元に無いブランチ
    let missing = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(
        head_relation(d, "feat/a", missing).1,
        HeadRelation::RemoteMissing
    );
    assert_eq!(head_relation(d, "feat/none", &b).1, HeadRelation::NoLocal);
}

#[test]
fn pr_status_and_pr_reviews_show_issue_comments() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    enable(&b, s.pid, |_| {});
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    // 例は架空のもの: 行のスレッドもレビューも無く、会話欄の普通のコメントだけがある
    b.save_pr_read(&PrRead {
        feature_id: s.feat,
        repo: "example-org/example-repo".into(),
        number: 19,
        state: "open".into(),
        read_at: Some(now_ms()),
        comments: json!([
            {"id": 501, "author": "alice", "body": "この関数名を変えてください", "created_at": "2026-12-01T00:00:00Z"},
            {"id": 502, "author": "bob", "body": "これは意図した動きですか？", "created_at": "2026-12-01T01:00:00Z"}
        ]),
        comments_seen: 501,
        ..Default::default()
    })
    .unwrap();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (err, t) = call(&main, "pr_status", json!({"project": "p"}));
    assert!(!err, "{t}");
    assert!(t.contains("会話欄のコメント 2 件（新しい 1 件）"), "{t}");
    let epic = b
        .create_epic(&NewEpic {
            project_id: Some(s.pid),
            base_branch: Some("feat/a".into()),
            review_fix: true,
            ..NewEpic::new("直す", "PR の指摘を直す")
        })
        .unwrap();
    let w = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: epic.id },
    );
    let (err, t) = call(&w, "pr_reviews", json!({}));
    assert!(!err, "{t}");
    assert!(
        t.contains("- alice（2026-12-01T00:00:00Z）[直す指摘らしい]: この関数名を変えてください")
            && t.contains("- bob（2026-12-01T01:00:00Z）[質問らしい（返事が要りそう）・新しい]: これは意図した動きですか？")
            && t.contains("pr_comment_draft"),
        "{t}"
    );
}

#[test]
fn pr_comments_cuts_long_lists_to_gists_and_reads_one_in_full() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    // 例は架空のもの: 1 件ごとの上限を超える長いコメントが 30 件（全体の上限を超える）
    let body = |i: usize| {
        format!(
            "![must](https://example.invalid/m.png) 指摘 {i}: {}",
            "あ".repeat(3000)
        )
    };
    let comments: Vec<Value> = (0..30)
        .map(|i| json!({"id": 100 + i, "author": "alice", "body": body(i), "created_at": "2026-12-01T00:00:00Z"}))
        .collect();
    b.save_pr_read(&PrRead {
        feature_id: s.feat,
        number: 19,
        state: "open".into(),
        read_at: Some(now_ms()),
        comments: json!(comments),
        comments_seen: 200,
        ..Default::default()
    })
    .unwrap();
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    // 連携を入れていない Project では使えない
    let (err, t) = call(
        &main,
        "pr_comments",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(err && t.contains("入れていません"), "{t}");
    enable(&b, s.pid, |_| {});
    let (err, t) = call(
        &main,
        "pr_comments",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(!err, "{t}");
    let full = t.matches("全文は item=c").count();
    let gists = t.matches("長くなったので要点だけ").count();
    assert!(
        t.chars().count() < crate::github_comments::TOTAL_LIMIT + 30 * 300
            && gists > 0
            && full + gists >= 30
            && t.contains("要点: [must] 指摘 29: あ")
            && t.contains("件は要点だけにしました"),
        "{full} {gists}"
    );
    // 1 件だけなら上限なしで全文
    let (err, t) = call(
        &main,
        "pr_comments",
        json!({"project": "p", "feature": "feat/a", "item": "#c129"}),
    );
    assert!(!err && t.contains(&body(29)) && !t.contains("残り"), "{t}");
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000IHDR";

#[test]
fn drafts_take_image_attachments_only_from_the_project_and_its_worktrees() {
    let s = setup();
    let b = Board::open(&s.path).unwrap();
    // 本物のディレクトリ: Project・Epic の worktree・外
    let proj = s._dir.path().join("proj");
    let wt = s._dir.path().join("wt");
    let outside = s._dir.path().join("outside");
    for d in [&proj, &wt, &outside, &proj.join(".shared")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(proj.join(".shared/before.png"), PNG).unwrap();
    std::fs::write(wt.join("after.png"), PNG).unwrap();
    std::fs::write(outside.join("secret.png"), PNG).unwrap();
    std::fs::write(wt.join("notes.txt"), "x").unwrap();
    b.update_project(
        s.pid,
        &NewProject {
            name: "p".into(),
            dir: proj.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap();
    enable(&b, s.pid, |g| {
        g.replies = true;
        g.create_pr = true;
    });
    b.set_feature_pr(s.feat, None, Some(19)).unwrap();
    b.set_feature_state(s.feat, FeatureState::InReview, Some("abc"))
        .unwrap();
    let epic = b
        .create_epic(&NewEpic {
            project_id: Some(s.pid),
            base_branch: Some("feat/a".into()),
            review_fix: true,
            ..NewEpic::new("直す", "PR の指摘を直す")
        })
        .unwrap();
    b.set_epic_workdir(epic.id, wt.to_str().unwrap(), Some("x"), None)
        .unwrap();
    let w = server(
        Board::open(&s.path).unwrap(),
        Role::Worker { epic_id: epic.id },
    );
    // 作業ディレクトリからの相対パスと、Project の共有するディレクトリの絶対パス
    let (err, t) = call(
        &w,
        "pr_comment_draft",
        json!({"body": "前後です: ![後](attachment:2)", "attachments": [proj.join(".shared/before.png"), "after.png"]}),
    );
    assert!(!err, "{t}");
    assert!(t.contains("画像 2 枚を添付"), "{t}");
    let d = w.board.list_pr_drafts(s.feat).unwrap().pop().unwrap();
    assert_eq!(
        d.attachments
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        vec!["before.png", "after.png"]
    );
    // 写しが Task Board の隣にある（worktree を片付けても消えない）
    for a in &d.attachments {
        assert!(w.board.asset_path(a).unwrap().exists());
    }
    let (_, t) = call(&w, "pr_drafts", json!({}));
    assert!(
        t.contains("人間が手で貼る）: before.png（16 B）・after.png（16 B）"),
        "{t}"
    );
    // 外・`..` で出る・画像でない・無いファイルは断る（下書きは増えない）
    let n = w.board.list_pr_drafts(s.feat).unwrap().len();
    for (bad, why) in [
        (json!([outside.join("secret.png")]), "外なので"),
        (json!(["../outside/secret.png"]), "外なので"),
        (json!(["notes.txt"]), "添付できる画像は"),
        (json!(["nothing.png"]), "画像がありません"),
        (json!("after.png"), "配列"),
        (
            json!(["after.png", proj.join(".shared/before.png"), "after.png"]),
            "同じ名前",
        ),
    ] {
        let (err, t) = call(
            &w,
            "pr_comment_draft",
            json!({"body": "x", "attachments": bad}),
        );
        assert!(err && t.contains(why), "{bad}: {t}");
    }
    assert_eq!(w.board.list_pr_drafts(s.feat).unwrap().len(), n);
    // 返信にも付けられる
    let tid = b
        .sync_pr_threads(
            s.feat,
            &[ThreadIn {
                node_id: "T1".into(),
                path: "a.rs".into(),
                line: Some(1),
                resolved: false,
                outdated: false,
                can_reply: true,
                can_resolve: true,
                diff_hunk: String::new(),
                comments: json!([{"id": 1, "author": "r", "body": "b", "created_at": "t"}]),
            }],
        )
        .unwrap()[0];
    let (err, t) = call(
        &w,
        "pr_reply_draft",
        json!({"thread": tid, "body": "直しました", "attachments": ["after.png"]}),
    );
    assert!(!err && t.contains("画像 1 枚"), "{t}");
    // 前のバージョンが上げた ref は pr_status（Main）・pr_drafts（Epic Agent）に出る（片付けのため）
    b.set_pr_draft_assets(
        d.id,
        &ccc2_board::pr_assets::Uploaded {
            method: "hidden_ref".into(),
            ref_name: "refs/ccc/assets/c0ffee".into(),
            commit: "c0ffee".into(),
            urls: vec!["U1".into(), "U2".into()],
        },
    )
    .unwrap();
    let (_, t) = call(&w, "pr_drafts", json!({}));
    assert!(
        t.contains("前のバージョンが画像 2 枚を上げた ref: refs/ccc/assets/c0ffee"),
        "{t}"
    );
    let main = server(Board::open(&s.path).unwrap(), Role::Main);
    let (_, t) = call(
        &main,
        "pr_status",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(t.contains("画像をリポジトリに上げた ref 1 件"), "{t}");
    assert!(t.contains("refs/ccc/assets/c0ffee（#"), "{t}");
    // ref の無い記録は片付けの一覧に出さない
    b.set_pr_draft_assets(d.id, &ccc2_board::pr_assets::Uploaded::default())
        .unwrap();
    let (_, t) = call(&w, "pr_drafts", json!({}));
    assert!(
        t.contains("添付（GitHub には上げず、人間が手で貼る）"),
        "{t}"
    );
    assert!(!t.contains("refs/ccc/assets"), "{t}");
    let (_, t) = call(
        &main,
        "pr_status",
        json!({"project": "p", "feature": "feat/a"}),
    );
    assert!(!t.contains("refs/ccc/assets"), "{t}");
    // Main の pr_create: 相対パスは Project のディレクトリから。Epic の worktree の絶対パスも読める
    let other = b
        .add_feature(&NewFeature {
            project_id: Some(s.pid),
            repo: proj.to_string_lossy().into_owned(),
            name: "feat/c".into(),
            parent_id: Some(s.trunk),
            ..Default::default()
        })
        .unwrap();
    let (err, t) = call(
        &main,
        "pr_create",
        json!({"project": "p", "feature": "feat/c", "title": "C", "body": "画面",
               "attachments": [".shared/before.png", wt.join("after.png")]}),
    );
    assert!(!err, "{t}");
    assert!(
        t.contains("画像 2 枚") && t.contains("「手で貼る」印に替えて"),
        "{t}"
    );
    assert_eq!(
        main.board.list_pr_drafts(other.id).unwrap()[0]
            .attachments
            .len(),
        2
    );
}
