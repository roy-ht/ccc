use super::*;
use std::fs;

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

fn setup(name: &str) -> (Tmp, Repo) {
    let dir = std::env::temp_dir().join(format!("ccc2-stack-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("a.txt"), "1\n2\n3\n").unwrap();
    fs::write(dir.join("b.txt"), "x\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let repo = Repo::discover(&dir).unwrap();
    (Tmp(dir), repo)
}

fn task_change(repo: &Repo, tmp: &Tmp, id: i64, file: &str, content: &str) -> StackItem {
    let wt = tmp.0.join(format!("wt-{id}"));
    let w = repo
        .create_worktree(&wt, &format!("ccc/task-{id}"), "main")
        .unwrap();
    fs::write(wt.join(file), content).unwrap();
    let r = Repo::discover(&wt).unwrap();
    assert!(r.commit_all(&format!("task {id}")).unwrap());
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
    git(&tmp.0, &["merge", "-q", "--ff-only", "ccc/pr/1"]);
    assert!(repo.is_merged_into("main", &a).unwrap());
}

#[test]
fn squash_merged_change_is_detected() {
    let (tmp, repo) = setup("squash");
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\nsquash\n");
    assert!(!repo.is_merged_into("main", &a).unwrap());
    git(&tmp.0, &["merge", "-q", "--squash", "ccc/task-1"]);
    git(&tmp.0, &["commit", "-q", "-m", "squashed"]);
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
        .create_worktree(&tmp.0.join("wt"), "ccc/task-9", "main")
        .unwrap();
    let r = Repo::discover(&w.path).unwrap();
    assert_eq!(
        r.main_root().unwrap().canonicalize().unwrap(),
        tmp.0.canonicalize().unwrap()
    );
}
