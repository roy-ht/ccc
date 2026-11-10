use super::*;
use std::fs;

/// テストの一時ディレクトリ（終われば片付く）。
struct Tmp(tempfile::TempDir);

impl Tmp {
    fn path(&self) -> &Path {
        self.0.path()
    }
}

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

fn setup(_name: &str) -> (Tmp, Repo) {
    let tmp = Tmp(tempfile::tempdir().unwrap());
    let dir = tmp.path().to_path_buf();
    git(&dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("a.txt"), "1\n2\n3\n").unwrap();
    fs::write(dir.join("b.txt"), "x\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let repo = Repo::discover(&dir).unwrap();
    (tmp, repo)
}

fn task_change(repo: &Repo, tmp: &Tmp, id: i64, file: &str, content: &str) -> StackItem {
    let wt = tmp.path().join(format!("wt-{id}"));
    let w = repo
        .create_worktree(&wt, &format!("ccc/task-{id}"), "main")
        .unwrap();
    fs::write(wt.join(file), content).unwrap();
    let r = Repo::discover(&wt).unwrap();
    assert!(r.commit_all(&format!("task {id}"), &[]).unwrap());
    StackItem {
        id,
        change_id: format!("c{id}"),
        title: format!("task {id}"),
        base_rev: w.base_rev,
        head_rev: format!("ccc/task-{id}"),
    }
}

#[test]
fn integration_merges_independent_changes_and_reports_conflicts() {
    let (tmp, repo) = setup("integ");
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    let c = task_change(&repo, &tmp, 3, "b.txt", "z\n"); // b と衝突
    let integ = repo
        .build_integration("main", &[a, b, c], &integration_ref("t"))
        .unwrap();
    assert!(integ.results[0].1.is_ok());
    assert!(integ.results[1].1.is_ok());
    assert_eq!(
        integ.results[2].1.clone().unwrap_err(),
        vec!["b.txt".to_string()]
    );
    // 統合ツリーには a と b の変更が入っている
    let show = |p: &str| {
        repo.git(&["show", &format!("{}:{p}", integration_ref("t"))])
            .unwrap()
    };
    assert_eq!(show("a.txt"), "1\n2\n3\n4\n");
    assert_eq!(show("b.txt"), "y\n");
    // ユーザーのブランチは動かない
    assert_eq!(repo.rev("main").unwrap(), integ.base_rev);
}

#[test]
fn bundle_branch_replays_selected_changes_with_trailer() {
    let (tmp, repo) = setup("bundle");
    let a = task_change(&repo, &tmp, 1, "a.txt", "0\n1\n2\n3\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    let head = repo
        .build_bundle_branch("main", "ccc/pr/1", &[a.clone(), b])
        .unwrap();
    let log = repo.commits("main", "ccc/pr/1").unwrap();
    assert_eq!(log.len(), 2);
    let msg = repo.git(&["log", "-1", "--format=%B", &head]).unwrap();
    assert!(msg.contains("Ccc-Change: c2"), "{msg}");
    // 取り込まれたかの判定: main を PR ブランチまで進める
    assert!(!repo.is_merged_into("main", &a).unwrap());
    git(tmp.path(), &["merge", "-q", "--ff-only", "ccc/pr/1"]);
    assert!(repo.is_merged_into("main", &a).unwrap());
}

#[test]
fn squash_merged_change_is_detected() {
    let (tmp, repo) = setup("squash");
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\nsquash\n");
    assert!(!repo.is_merged_into("main", &a).unwrap());
    git(tmp.path(), &["merge", "-q", "--squash", "ccc/task-1"]);
    git(tmp.path(), &["commit", "-q", "-m", "squashed"]);
    assert!(repo.is_merged_into("main", &a).unwrap());
}

#[test]
fn trailer_is_appended_once() {
    assert_eq!(with_trailer("subject", "x"), "subject\n\nCcc-Change: x\n");
    assert_eq!(
        with_trailer("subject\n\nSigned-off-by: a <b>", "x"),
        "subject\n\nSigned-off-by: a <b>\nCcc-Change: x\n"
    );
    let once = with_trailer("s", "x");
    assert_eq!(with_trailer(&once, "x"), once);
}

#[test]
fn main_root_from_worktree() {
    let (tmp, repo) = setup("root");
    let w = repo
        .create_worktree(&tmp.path().join("wt"), "ccc/task-9", "main")
        .unwrap();
    let r = Repo::discover(&w.path).unwrap();
    assert_eq!(
        r.main_root().unwrap().canonicalize().unwrap(),
        tmp.path().canonicalize().unwrap()
    );
}

/// 開かれているブランチへのマージ: 作業ディレクトリごと進む。commit には trailer が残り、取り込み済みと判定できる
#[test]
fn merge_into_checked_out_branch() {
    let (tmp, repo) = setup("merge");
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    let before = repo.rev("main").unwrap();
    let out = repo
        .merge_into_branch("main", &[a.clone(), b.clone()], "merge bundle")
        .unwrap();
    let MergeOutcome::Merged(rev) = out else {
        panic!("{out:?}")
    };
    assert_eq!(repo.rev("main").unwrap(), rev);
    assert_eq!(repo.rev("main^1").unwrap(), before, "1 つ目の親は元の main");
    // 作業ディレクトリも進んでいる
    assert_eq!(
        fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
        "1\n2\n3\n4\n"
    );
    assert_eq!(fs::read_to_string(tmp.path().join("b.txt")).unwrap(), "y\n");
    // （テストの worktree は中に置いてあるので、管理しているファイルだけを見る）
    let st = repo
        .git(&["status", "--porcelain", "--untracked-files=no"])
        .unwrap();
    assert!(st.trim().is_empty(), "{st}");
    assert!(repo.is_merged_into("main", &a).unwrap());
    assert!(repo.is_merged_into("main", &b).unwrap());
    // もう一度は何もしない
    assert_eq!(
        repo.merge_into_branch("main", &[a], "again").unwrap(),
        MergeOutcome::AlreadyMerged
    );
}

/// 衝突するときと、作業ディレクトリに未コミットの変更があるときは、何も変えない
#[test]
fn merge_stops_on_conflict_or_dirty_worktree() {
    let (tmp, repo) = setup("merge-stop");
    let a = task_change(&repo, &tmp, 1, "b.txt", "y\n");
    // main 側でも同じ行を変える
    fs::write(tmp.path().join("b.txt"), "main\n").unwrap();
    git(tmp.path(), &["commit", "-q", "-am", "main side"]);
    let before = repo.rev("main").unwrap();
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
        MergeOutcome::Conflict(c) => {
            assert_eq!(c.change, 1);
            assert_eq!(c.files, vec!["b.txt".to_string()]);
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);

    let c = task_change(&repo, &tmp, 2, "a.txt", "1\n2\n3\n4\n");
    fs::write(tmp.path().join("a.txt"), "dirty\n").unwrap();
    assert!(matches!(
        repo.merge_into_branch("main", std::slice::from_ref(&c), "m")
            .unwrap(),
        MergeOutcome::Dirty(_)
    ));
    assert_eq!(repo.rev("main").unwrap(), before);
    assert_eq!(
        fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
        "dirty\n"
    );
}

/// どこでも開かれていないブランチは、参照だけを進める
#[test]
fn merge_into_branch_not_checked_out() {
    let (tmp, repo) = setup("merge-ref");
    git(tmp.path(), &["branch", "dev"]);
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    let main = repo.rev("main").unwrap();
    let out = repo
        .merge_into_branch("dev", std::slice::from_ref(&a), "m")
        .unwrap();
    assert!(matches!(out, MergeOutcome::Merged(_)));
    assert_eq!(repo.rev("main").unwrap(), main, "main は変わらない");
    assert!(repo.is_merged_into("dev", &a).unwrap());
    assert!(repo.merge_into_branch("nope", &[a], "m").is_err());
}
