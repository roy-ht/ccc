//! base を GitHub の最新にする（base_sync）の試験。GitHub の代わりに、取ってきた ref を手で作る。

use super::*;
use ccc2_board::*;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn commit(dir: &Path, file: &str, content: &str, msg: &str) {
    fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

fn rev(dir: &Path, r: &str) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", r])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

const FETCHED: &str = "refs/ccc/test/github/main";

struct S {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    board: Board,
    p: Project,
    f: Feature,
}

/// main（はじめ）→ feat/a（a.txt を変える）。GitHub の main は手元の main より 1 つ進んでいる
/// （`conflict` なら feat/a と同じ行を変える）。
fn setup(conflict: bool) -> S {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(&dir, "a.txt", "1\n2\n3\n", "はじめ");
    git(&dir, &["branch", "feat/a"]);
    git(&dir, &["checkout", "-q", "feat/a"]);
    commit(&dir, "a.txt", "1\nこちら\n3\n", "こちらの直し（Epic #7）");
    git(&dir, &["checkout", "-q", "main"]);
    // GitHub の main（架空の PR #50）を作って、取ってきた ref に置き、手元の main は戻す
    if conflict {
        commit(&dir, "a.txt", "1\nGitHub\n3\n", "相関図の直し (#50)");
    } else {
        commit(&dir, "b.txt", "x\n", "別のファイル (#50)");
    }
    git(&dir, &["update-ref", FETCHED, "HEAD"]);
    git(&dir, &["reset", "-q", "--hard", "HEAD~1"]);
    let board = Board::open(&tmp.path().join("board.db")).unwrap();
    let p = board
        .create_project(&NewProject {
            name: "p".into(),
            dir: dir.display().to_string(),
            ..Default::default()
        })
        .unwrap();
    let trunk = crate::features::ensure_trunk(&board, &p).unwrap();
    let f = board
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: dir.display().to_string(),
            name: "feat/a".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    let p = board.get_project(p.id).unwrap();
    S {
        _tmp: tmp,
        dir,
        board,
        p,
        f,
    }
}

fn enable(b: &Board, pid: i64) {
    b.set_project_github(
        pid,
        &GithubSettings {
            enabled: true,
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn behind_local_base_is_fast_forwarded_and_conflict_is_triaged() {
    let s = setup(true);
    // 本体の作業ディレクトリは feat/a を開いている（main を開いている作業ディレクトリは無い）
    git(&s.dir, &["checkout", "-q", "feat/a"]);
    let st = sync_fetched(&s.board, &s.p, &s.f, Some(FETCHED), 1000).unwrap();
    assert_eq!(st.local_state, LocalState::Advanced { n: 1 });
    assert_eq!(
        rev(&s.dir, "main"),
        rev(&s.dir, FETCHED),
        "手元の main を早送りした"
    );
    assert_eq!(st.compare.as_deref(), Some(rev(&s.dir, FETCHED).as_str()));
    assert_eq!(st.behind, 1);
    let t = st.triage.as_ref().expect("衝突の見込み");
    assert_eq!(t.files[0].path, "a.txt");
    assert_eq!(t.files[0].kind, ccc2_stack::ConflictKind::Semantic);
    assert_eq!(t.files[0].base_touches[0].pr, Some(50));
    let text = st.text("feat/a");
    assert!(text.contains("1 コミット遅れて"), "{text}");
    assert!(text.contains("衝突の見込み: あり"), "{text}");
    assert!(text.contains("載せ替えてください"), "{text}");
}

#[test]
fn dirty_worktree_of_base_is_not_touched_and_restack_goes_onto_github_head() {
    let s = setup(false);
    // main を開いている作業ディレクトリにコミットしていない変更がある
    fs::write(s.dir.join("a.txt"), "人間の書きかけ\n").unwrap();
    let before = rev(&s.dir, "main");
    enable(&s.board, s.p.id);
    let st = sync_fetched(&s.board, &s.p, &s.f, Some(FETCHED), now_ms()).unwrap();
    assert!(
        matches!(st.local_state, LocalState::Behind { n: 1, .. }),
        "{:?}",
        st.local_state
    );
    assert_eq!(rev(&s.dir, "main"), before, "手元の main は動かさない");
    assert_eq!(
        fs::read_to_string(s.dir.join("a.txt")).unwrap(),
        "人間の書きかけ\n",
        "未コミットの変更を壊さない"
    );
    assert_eq!(st.compare, st.remote, "GitHub の先頭と比べる");
    assert!(st.triage.is_none(), "別のファイルなので衝突しない");
    save(&s.board, s.f.id, &st).unwrap();
    // 載せ替えの前: GitHub の先頭の上に載せ替える印を置いて進める
    match before_restack(&s.board, &s.f, now_ms()) {
        BeforeRestack::Go(Some(t)) => assert!(t.contains("進めていません"), "{t}"),
        x => panic!("{x:?}"),
    }
    assert_eq!(
        s.board
            .get_meta(&format!("{RESTACK_ONTO}{}", s.f.id))
            .unwrap()
            .as_deref(),
        Some(rev(&s.dir, FETCHED).as_str())
    );
}

#[test]
fn diverged_base_is_reported_and_restack_is_held() {
    let s = setup(false);
    git(&s.dir, &["checkout", "-q", "feat/a"]);
    // 手元の main にだけあるコミット
    git(&s.dir, &["checkout", "-q", "main"]);
    commit(&s.dir, "c.txt", "手元だけ\n", "手元だけの直し");
    git(&s.dir, &["checkout", "-q", "feat/a"]);
    let before = rev(&s.dir, "main");
    enable(&s.board, s.p.id);
    let st = sync_fetched(&s.board, &s.p, &s.f, Some(FETCHED), now_ms()).unwrap();
    assert_eq!(
        st.local_state,
        LocalState::Diverged {
            ahead: 1,
            behind: 1
        }
    );
    assert_eq!(rev(&s.dir, "main"), before, "食い違っている手元は直さない");
    save(&s.board, s.f.id, &st).unwrap();
    match before_restack(&s.board, &s.f, now_ms()) {
        BeforeRestack::Hold(t) => {
            assert!(
                t.contains("食い違って") && t.contains("人間が確かめて"),
                "{t}"
            )
        }
        x => panic!("{x:?}"),
    }
}

#[test]
fn restack_waits_for_the_fetch_in_github_projects_and_not_elsewhere() {
    let s = setup(false);
    // 連携の無い Project: 待たずに進め、「確かめられていない」を添える
    match before_restack(&s.board, &s.f, now_ms()) {
        BeforeRestack::Go(Some(t)) => {
            assert!(t.contains("確かめられていません"), "{t}");
            assert!(t.contains("GitHub 連携を入れていません"), "{t}");
            assert!(t.contains("最後に取ってきた時刻"), "{t}");
        }
        x => panic!("{x:?}"),
    }
    assert!(pending(&s.board, s.f.id).is_none());
    // 連携のある Project: 頼みを置いて待つ
    enable(&s.board, s.p.id);
    assert_eq!(
        before_restack(&s.board, &s.f, now_ms()),
        BeforeRestack::Wait
    );
    let r = pending(&s.board, s.f.id).expect("頼みを置いた");
    assert_eq!(r.why, SyncWhy::Restack);
    assert_eq!(
        before_restack(&s.board, &s.f, now_ms()),
        BeforeRestack::Wait
    );
    // 取ってこられなかった: 確かめないまま進め、理由と最後の時刻を添える
    s.board
        .delete_meta(&format!("{BASE_SYNC}{}", s.f.id))
        .unwrap();
    let st = local_only(
        &s.board,
        &s.p,
        &s.f,
        true,
        Some("トークンがありません".into()),
        now_ms(),
    )
    .unwrap();
    save(&s.board, s.f.id, &st).unwrap();
    match before_restack(&s.board, &s.f, now_ms()) {
        BeforeRestack::Go(Some(t)) => {
            assert!(t.contains("トークンがありません"), "{t}");
            assert!(t.contains("確かめられていません"), "{t}");
        }
        x => panic!("{x:?}"),
    }
    // 頼みが時間内にこなされない（GitHub 連携のスレッドが動いていない）: 待つのをやめて進める
    request(&s.board, &s.f, SyncWhy::Restack, None).unwrap();
    match before_restack(&s.board, &s.f, now_ms() + WAIT_MS + 1) {
        BeforeRestack::Go(Some(t)) => assert!(t.contains("時間内に"), "{t}"),
        x => panic!("{x:?}"),
    }
}

#[test]
fn restack_conflict_passes_the_triage_to_the_fix_epic() {
    let s = setup(true);
    git(&s.dir, &["checkout", "-q", "feat/a"]);
    // 手元の main を GitHub の先頭まで進めてから載せ替える（衝突する）
    let st = sync_fetched(&s.board, &s.p, &s.f, Some(FETCHED), now_ms()).unwrap();
    assert_eq!(st.local_state, LocalState::Advanced { n: 1 });
    let r = crate::features::restack_noted(&s.board, &s.f, Some(&st.local_text())).unwrap();
    let t = r.texts.join("\n");
    assert!(t.contains("衝突しました"), "{t}");
    assert!(t.contains("衝突の見立て"), "{t}");
    assert!(t.contains("PR #50 の"), "{t}");
    let ep = s
        .board
        .list_epics()
        .unwrap()
        .into_iter()
        .find(|e| e.base.as_deref() == Some(&format!("restack:{}", s.f.id)))
        .expect("直しの Epic");
    assert!(ep.goal.contains("ccc2 の見立て"), "{}", ep.goal);
    assert!(ep.goal.contains("人間が決めることの候補"), "{}", ep.goal);
    assert!(ep.goal.contains("open_decisions"), "{}", ep.goal);
    let crit = s.board.list_criteria(ep.id).unwrap();
    assert!(
        crit.iter()
            .any(|c| c.text.contains("人間が決めることの候補")),
        "{crit:?}"
    );
    // 知らせ（Main session へ）にも見立てと base の文が出る
    let msgs = s.board.recent_messages(50).unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.body.contains("衝突の見立て") && m.body.contains("早送りしました")),
        "{msgs:?}"
    );
}

#[test]
fn line_text_tells_only_whether_base_is_latest() {
    let mut s = BaseStatus {
        base: "main".into(),
        local_state: LocalState::Same,
        ..Default::default()
    };
    assert_eq!(s.line_text(), "main: GitHub の最新です");
    s.behind = 3;
    assert!(
        s.line_text()
            .starts_with("main: GitHub の最新より 3 件遅れています")
    );
    s.local_state = LocalState::Unverified;
    assert_eq!(
        s.line_text(),
        "main: GitHub の最新か確かめられていません（最後に確かめた時刻: 分かりません）"
    );
    s.local_state = LocalState::Diverged {
        ahead: 1,
        behind: 2,
    };
    assert!(s.line_text().contains("食い違っています"));
}
