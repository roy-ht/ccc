//! アカウントをまたいで共有するフィーチャーブランチの木（shared.rs）と、木を直す道具のテスト。
//! 2 つの Board（別々の board.db = 別々のアカウント）が、同じ手元の clone を扱う。名前はすべて架空。

use crate::features;
use crate::shared;
use ccc2_board::{Board, FeatureKind, FeatureState, NewEpic, NewFeature, NewProject, Project};
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(repo: &Path, branch: &str, file: &str, text: &str) {
    git(repo, &["checkout", "-q", branch]);
    std::fs::write(repo.join(file), text).unwrap();
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", &format!("{branch}: {file}")]);
    git(repo, &["checkout", "-q", "main"]);
}

fn setup() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    (t, repo)
}

/// 1 つのアカウントの Board（board-id を決めておく）と、同じリポジトリの Project。
fn account(id: &str, repo: &Path, trunk: Option<&str>) -> (Board, Project) {
    let b = Board::open_in_memory().unwrap();
    b.set_meta("board_id", id).unwrap();
    let p = b
        .create_project(&NewProject {
            name: "demo-web".into(),
            dir: repo.display().to_string(),
            ..Default::default()
        })
        .unwrap();
    if let Some(t) = trunk {
        b.set_project_branching(p.id, Some(t), false, ccc2_board::PrMergeMethod::Squash, "")
            .unwrap();
    }
    let p = b.get_project(p.id).unwrap();
    (b, p)
}

/// 木を比べやすい形にする（名前・種類・分岐元・状態・PR の番号）。
fn tree(b: &Board, p: &Project) -> Vec<String> {
    let p = b.get_project(p.id).unwrap();
    let rows = b.project_features(p.id).unwrap();
    let mut v: Vec<String> = rows
        .iter()
        .map(|f| {
            let parent = f
                .parent_id
                .and_then(|id| rows.iter().find(|x| x.id == id))
                .map(|x| x.name.clone())
                .unwrap_or_else(|| "-".into());
            format!(
                "{} {} parent={} {} pr={:?} fork={}",
                f.name,
                f.kind.as_str(),
                parent,
                f.state.as_str(),
                f.pr_number,
                f.fork_rev.as_deref().unwrap_or("-")
            )
        })
        .collect();
    v.push(format!("default={}", p.trunk.as_deref().unwrap_or("-")));
    v.sort();
    v
}

fn shared_text(repo: &Path) -> String {
    std::fs::read_to_string(repo.join(".git/.ccc2/shared.json")).unwrap_or_default()
}

/// 完了条件 1: 2 つのアカウントの ccc2 が同じリポジトリを扱ったとき、同じ木（名前・親・状態・default）が見える。
/// 作る・PR を記録する・削除する・マージ済みにする、のどれもほかのアカウントへ伝わる
#[test]
fn two_accounts_see_the_same_branch_tree() {
    let (_t, repo) = setup();
    let (a, pa) = account("aaaaaa", &repo, Some("main"));
    let (b, pb) = account("bbbbbb", &repo, None);

    let (fa, _) = features::create_feature(&a, &pa, "feat/chat", None).unwrap();
    features::create_feature(&a, &pa, "feat/next", Some("feat/chat")).unwrap();
    features::create_feature(&a, &pa, "feat/old", None).unwrap();
    // 印は git の共通のディレクトリの下にある（作業ツリーの中ではない）
    assert!(repo.join(".git/.ccc2/shared.json").is_file());
    assert!(repo.join(".git/.ccc2/lock").is_file());
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());

    shared::sync(&b, &pb).unwrap();
    assert_eq!(tree(&a, &pa), tree(&b, &pb));
    // 合わせたことは Main session に知らせる
    let msgs = b.recent_messages(100).unwrap();
    assert!(
        msgs.iter().any(|m| m.notify_main != 0
            && m.body.contains("共通の印")
            && m.body.contains("feat/next")),
        "{:?}",
        msgs.iter().map(|m| &m.body).collect::<Vec<_>>()
    );

    // B が PR を記録し、feat/old を削除する → A に伝わる
    let fb = b.project_feature(pb.id, "feat/chat").unwrap().unwrap();
    features::set_pr(&b, &pb, &fb, None, Some(19)).unwrap();
    let old = b.project_feature(pb.id, "feat/old").unwrap().unwrap();
    features::abandon(&b, &old).unwrap();
    shared::sync(&a, &pa).unwrap();
    assert_eq!(tree(&a, &pa), tree(&b, &pb));
    assert_eq!(a.get_feature(fa.id).unwrap().pr_number, Some(19));
    let ca = a
        .project_feature(pa.id, "canceled/feat/old")
        .unwrap()
        .unwrap();
    assert_eq!(ca.state, FeatureState::Abandoned);
    assert_eq!(ca.canceled_from.as_deref(), Some("feat/old"));
    // 戻すのも伝わる
    features::restore(&a, &ca).unwrap();
    shared::sync(&b, &pb).unwrap();
    assert_eq!(tree(&a, &pa), tree(&b, &pb));

    // A がマージ済みに確定すると、B は印を読んで同じ状態になり、確定を二重に行わない
    commit(&repo, "feat/chat", "chat.txt", "chat\n");
    git(&repo, &["merge", "-q", "--squash", "feat/chat"]);
    git(&repo, &["commit", "-q", "-m", "squash chat"]);
    let got = features::detect_merged(&a).unwrap();
    assert!(got.iter().any(|t| t.contains("自動で確定")), "{got:?}");
    let got_b = features::detect_merged(&b).unwrap();
    assert!(
        !got_b.iter().any(|t| t.contains("自動で確定")),
        "B は確定し直さない: {got_b:?}"
    );
    assert_eq!(tree(&a, &pa), tree(&b, &pb));
    let next_b = b.project_feature(pb.id, "feat/next").unwrap().unwrap();
    assert_eq!(
        b.get_feature(next_b.parent_id.unwrap()).unwrap().name,
        "main",
        "子の分岐元は main に付け替わる"
    );

    // default ブランチを変えると伝わる（git にあるものだけ）
    git(&repo, &["branch", "develop", "main"]);
    shared::with_shared(&b, &pb, || {
        b.set_project_branching(
            pb.id,
            Some("develop"),
            false,
            ccc2_board::PrMergeMethod::Squash,
            "",
        )
        .map_err(|e| e.to_string())
    })
    .unwrap();
    shared::sync(&a, &pa).unwrap();
    assert_eq!(
        a.get_project(pa.id).unwrap().trunk.as_deref(),
        Some("develop")
    );
}

/// git に無い default ブランチは印に書かない。印に default があれば、自分の記録の古い default は「古い default の登録」になり、
/// state=forget で外せる（子は default の下へ）
#[test]
fn missing_default_is_not_shared_and_can_be_forgotten() {
    let (_t, repo) = setup();
    git(&repo, &["branch", "feat/ui", "main"]);
    commit(&repo, "feat/ui", "ui.txt", "ui\n");
    // B は、git に無い feat/ghost を default にしてしまっていた（架空の再現）
    let (b, pb) = account("bbbbbb", &repo, Some("feat/ghost"));
    let ghost = features::ensure_trunk(&b, &pb).unwrap();
    b.add_feature(&NewFeature {
        project_id: Some(pb.id),
        repo: repo.display().to_string(),
        name: "feat/ui".into(),
        kind: Some(FeatureKind::Feature),
        parent_id: Some(ghost.id),
        fork_rev: None,
        state: None,
    })
    .unwrap();
    shared::sync(&b, &pb).unwrap();
    let text = shared_text(&repo);
    assert!(!text.contains("\"default\": \"feat/ghost\""), "{text}");
    assert!(
        !text.contains("feat/ghost"),
        "git に無いものは書かない: {text}"
    );

    // A が main を default にすると、B の default も main になり、feat/ghost は古い登録として知らせる
    let (a, pa) = account("aaaaaa", &repo, Some("main"));
    shared::sync(&a, &pa).unwrap();
    shared::sync(&b, &pb).unwrap();
    let pb = b.get_project(pb.id).unwrap();
    assert_eq!(pb.trunk.as_deref(), Some("main"));
    assert!(
        b.recent_messages(100)
            .unwrap()
            .iter()
            .any(|m| m.body.contains("feat/ghost") && m.body.contains("state=forget")),
    );
    // Main の道具でも外せる（画面の「登録を外す」と同じ features::forget）
    let s = crate::tests::server_for(b, crate::Role::Main);
    let (err, t) = crate::tests::call_raw(
        &s,
        "feature_update",
        serde_json::json!({"project":"demo-web","feature":"feat/ghost","state":"forget"}),
    );
    assert!(!err && t.contains("登録を外しました"), "{t}");
    let b = &s.board;
    assert!(b.project_feature(pb.id, "feat/ghost").unwrap().is_none());
    let ui = b.project_feature(pb.id, "feat/ui").unwrap().unwrap();
    assert_eq!(b.get_feature(ui.parent_id.unwrap()).unwrap().name, "main");
    // git にあるものは外せない
    let (err, t) = crate::tests::call_raw(
        &s,
        "feature_update",
        serde_json::json!({"project":"demo-web","feature":"feat/ui","state":"forget"}),
    );
    assert!(err && t.contains("git にある"), "{t}");
    // A にも同じ木が見える
    shared::sync(&a, &pa).unwrap();
    assert_eq!(tree(&a, &pa), tree(b, &pb));
}

/// 完了条件 5: 印に Epic の中身・会話が入らない（入るのは決めたキーだけ）
#[test]
fn shared_file_holds_no_epic_content() {
    let (_t, repo) = setup();
    let (a, pa) = account("aaaaaa", &repo, Some("main"));
    features::create_feature(&a, &pa, "feat/chat", None).unwrap();
    let secret = "架空の秘密の目的-7f3a";
    let e = a
        .create_epic(&NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(pa.id),
            base_branch: Some("feat/chat".into()),
            criteria: vec![format!("{secret}の完了条件")],
            ..NewEpic::new(format!("{secret}のタイトル"), secret)
        })
        .unwrap();
    a.add_message(&ccc2_board::NewMessage {
        epic_id: Some(e.id),
        kind: ccc2_board::MessageKind::System,
        author: "main".into(),
        body: format!("{secret}の会話"),
        reference: None,
        notify_main: false,
    })
    .unwrap();
    let f = a.project_feature(pa.id, "feat/chat").unwrap().unwrap();
    features::set_pr(&a, &pa, &f, Some("https://example.invalid/pr/3"), Some(3)).unwrap();
    features::mark_in_review(&a, &pa, &f).unwrap();

    let text = shared_text(&repo);
    assert!(!text.contains("架空の秘密"), "{text}");
    assert!(
        !text.contains("example.invalid"),
        "PR の URL も入れない: {text}"
    );
    assert!(!text.contains("Epic"), "{text}");
    // キーは決めたものだけ
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let keys =
        |o: &serde_json::Value| -> Vec<String> { o.as_object().unwrap().keys().cloned().collect() };
    for k in keys(&v) {
        assert!(["version", "branches"].contains(&k.as_str()), "{k}");
    }
    for k in keys(&v["branches"]) {
        assert!(["default", "items"].contains(&k.as_str()), "{k}");
    }
    let allowed = [
        "parent",
        "fork",
        "state",
        "pr_number",
        "canceled_from",
        "restack_by",
        "by",
        "updated_at",
    ];
    for (_, item) in v["branches"]["items"].as_object().unwrap() {
        for k in keys(item) {
            assert!(allowed.contains(&k.as_str()), "{k}");
        }
        // 作った Board は ID だけ
        assert_eq!(item["by"], "aaaaaa");
    }
}

/// 親の付け替え（道具）・中身がほかのブランチに入りきったブランチの知らせ・移行の計画と実行
#[test]
fn reparent_containment_and_migration() {
    let (_t, repo) = setup();
    // 架空の再現: 実在しない default の下に 3 本。feat/agent は feat/chat に入りきっている
    git(&repo, &["branch", "feat/agent", "main"]);
    commit(&repo, "feat/agent", "agent.txt", "agent\n");
    git(&repo, &["branch", "feat/chat", "feat/agent"]);
    commit(&repo, "feat/chat", "chat.txt", "chat\n");
    git(&repo, &["branch", "feat/paper", "main"]);
    commit(&repo, "feat/paper", "paper.txt", "paper\n");
    let (b, pb) = account("bbbbbb", &repo, Some("feat/ghost"));
    let ghost = features::ensure_trunk(&b, &pb).unwrap();
    for n in ["feat/agent", "feat/chat", "feat/paper"] {
        let fork = git(&repo, &["merge-base", "main", n]);
        b.add_feature(&NewFeature {
            project_id: Some(pb.id),
            repo: repo.display().to_string(),
            name: n.into(),
            kind: Some(FeatureKind::Feature),
            parent_id: Some(ghost.id),
            fork_rev: Some(fork),
            state: None,
        })
        .unwrap();
    }
    // 入りきっている知らせ（1 度だけ）
    let t = features::detect_contained(&b).unwrap();
    assert_eq!(t.len(), 1, "{t:?}");
    assert!(
        t[0].contains("feat/agent の中身はすべて feat/chat に入っている")
            && t[0].contains("マージされたようです"),
        "{}",
        t[0]
    );
    assert!(features::detect_contained(&b).unwrap().is_empty());

    // 移行の計画（何も変えない）
    let s = crate::tests::server_for(b, crate::Role::Main);
    let (err, plan) = crate::tests::call_raw(
        &s,
        "feature_migrate",
        serde_json::json!({"project":"demo-web"}),
    );
    assert!(!err, "{plan}");
    assert!(
        plan.contains("default ブランチを feat/ghost から main にする"),
        "{plan}"
    );
    assert!(plan.contains("feat/ghost の登録を外す"), "{plan}");
    assert!(
        plan.contains("feat/chat の分岐元を feat/agent にする"),
        "{plan}"
    );
    assert!(plan.contains("feat/paper の分岐元を main にする"), "{plan}");
    assert!(plan.contains("feat/agent → feat/chat"), "{plan}");
    assert!(plan.contains("これは計画です"), "{plan}");
    assert!(!shared_text(&repo).contains("feat/ghost"));
    // 行う
    let (err, done) = crate::tests::call_raw(
        &s,
        "feature_migrate",
        serde_json::json!({"project":"demo-web","apply":true}),
    );
    assert!(!err && !done.contains("できませんでした"), "{done}");
    let b = &s.board;
    let pb = b.get_project(pb.id).unwrap();
    assert_eq!(pb.trunk.as_deref(), Some("main"));
    assert!(b.project_feature(pb.id, "feat/ghost").unwrap().is_none());
    let parent_of = |n: &str| {
        let f = b.project_feature(pb.id, n).unwrap().unwrap();
        b.get_feature(f.parent_id.unwrap()).unwrap().name
    };
    assert_eq!(parent_of("feat/chat"), "feat/agent");
    assert_eq!(parent_of("feat/paper"), "main");
    // 計画をもう一度作ると、直すところは無い
    let (_, again) = crate::tests::call_raw(
        &s,
        "feature_migrate",
        serde_json::json!({"project":"demo-web"}),
    );
    assert!(again.contains("直すところはありません"), "{again}");

    // 親の付け替え（道具）。子孫は分岐元にできない
    let (err, t) = crate::tests::call_raw(
        &s,
        "feature_update",
        serde_json::json!({"project":"demo-web","feature":"feat/agent","parent":"feat/chat"}),
    );
    assert!(err && t.contains("子孫"), "{t}");
    let (err, t) = crate::tests::call_raw(
        &s,
        "feature_update",
        serde_json::json!({"project":"demo-web","feature":"feat/paper","parent":"feat/chat"}),
    );
    assert!(
        !err && t.contains("feat/paper の分岐元を main から feat/chat に付け替えました"),
        "{t}"
    );
    assert_eq!(parent_of("feat/paper"), "feat/chat");

    // ほかのアカウントは印から同じ木を読む
    let (a, pa) = account("aaaaaa", &repo, None);
    shared::sync(&a, &pa).unwrap();
    assert_eq!(tree(&a, &pa), tree(b, &pb));
}

/// 載せ替えの衝突を直している Board があれば、ほかの Board はその間そのブランチを載せ替えない
#[test]
fn restack_fix_by_another_account_blocks_restack() {
    let (_t, repo) = setup();
    let (a, pa) = account("aaaaaa", &repo, Some("main"));
    let (fa, _) = features::create_feature(&a, &pa, "feat/chat", None).unwrap();
    a.set_feature_conflict(fa.id, Some("abc（a.txt）")).unwrap();
    shared::sync(&a, &pa).unwrap();
    assert!(shared_text(&repo).contains("\"restack_by\": \"aaaaaa\""));
    let (b, pb) = account("bbbbbb", &repo, None);
    shared::sync(&b, &pb).unwrap();
    let fb = b.project_feature(pb.id, "feat/chat").unwrap().unwrap();
    assert!(
        fb.conflict.as_deref().unwrap_or("").contains("aaaaaa"),
        "{:?}",
        fb.conflict
    );
    // 印の restack_by は B が書き換えない
    shared::sync(&b, &pb).unwrap();
    assert!(shared_text(&repo).contains("\"restack_by\": \"aaaaaa\""));
    // A が直し終えると、B の印も消える
    a.set_feature_conflict(fa.id, None).unwrap();
    shared::sync(&a, &pa).unwrap();
    shared::sync(&b, &pb).unwrap();
    assert!(b.get_feature(fb.id).unwrap().conflict.is_none());
}
