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

/// `changes` を main の先頭の上に積み直したブランチ `name` を作る（フィーチャーブランチの代わり）。
fn branch_with(repo: &Repo, name: &str, changes: &[StackItem]) -> String {
    let p = repo.prepare_merge("main", changes).unwrap().unwrap();
    repo.update_ref(&format!("refs/heads/{name}"), &p.head)
        .unwrap();
    p.head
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
fn prepared_merge_replays_changes_with_trailer_and_keeps_refs() {
    let (tmp, repo) = setup("prepare");
    let a = task_change(&repo, &tmp, 1, "a.txt", "0\n1\n2\n3\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    let before = repo.rev("main").unwrap();
    let p = repo
        .prepare_merge("main", &[a.clone(), b])
        .unwrap()
        .unwrap();
    assert_eq!(p.base_rev, before);
    assert_eq!(
        repo.rev("main").unwrap(),
        before,
        "積み直すだけでは動かない"
    );
    assert_eq!(repo.commits("main", &p.head).unwrap().len(), 2);
    let msg = repo.git(&["log", "-1", "--format=%B", &p.head]).unwrap();
    assert!(msg.contains("Ccc-Change: c2"), "{msg}");
    // 取り込まれたかの判定: main を進める
    assert!(!repo.is_merged_into("main", &a).unwrap());
    assert_eq!(
        repo.advance_branch("main", &before, &p.head).unwrap(),
        Advance::Done
    );
    assert!(repo.is_merged_into("main", &a).unwrap());
    // 動いた後に古い先頭から進めようとしたら何も変えない
    assert_eq!(
        repo.advance_branch("main", &before, &p.head).unwrap(),
        Advance::Moved
    );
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
        .merge_into_branch("main", &[a.clone(), b.clone()])
        .unwrap();
    let MergeOutcome::Merged(rev) = out else {
        panic!("{out:?}")
    };
    assert_eq!(repo.rev("main").unwrap(), rev);
    assert_eq!(
        repo.rev("main~2").unwrap(),
        before,
        "マージの commit を作らずにまっすぐ積む"
    );
    assert_eq!(repo.rev("main^2").ok(), None, "親は 1 つだけ");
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
        repo.merge_into_branch("main", &[a]).unwrap(),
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
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Conflict(c) => {
            assert_eq!(c.change, 1);
            assert_eq!(c.files, vec!["b.txt".to_string()]);
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);

    let c = task_change(&repo, &tmp, 2, "a.txt", "1\n2\n3\n4\n");
    fs::write(tmp.path().join("a.txt"), "dirty\n").unwrap();
    match repo
        .merge_into_branch("main", std::slice::from_ref(&c))
        .unwrap()
    {
        MergeOutcome::Dirty(dir, files) => {
            assert_eq!(
                dir.canonicalize().unwrap(),
                tmp.path().canonicalize().unwrap()
            );
            assert_eq!(files, vec!["a.txt".to_string()]);
        }
        o => panic!("{o:?}"),
    }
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
        .merge_into_branch("dev", std::slice::from_ref(&a))
        .unwrap();
    assert!(matches!(out, MergeOutcome::Merged(_)));
    assert_eq!(repo.rev("main").unwrap(), main, "main は変わらない");
    assert!(repo.is_merged_into("dev", &a).unwrap());
    assert!(repo.merge_into_branch("nope", &[a]).is_err());
}

/// マージで新しく入るファイルと同じ場所に、管理していないファイル（ignore されたものも）があるときも、
/// 上書きせずに未コミットの変更として止める
#[test]
fn merge_stops_on_untracked_file_in_the_way() {
    let (tmp, repo) = setup("merge-untracked");
    fs::write(tmp.path().join(".gitignore"), "NOTES.md\n").unwrap();
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "ignore"]);
    let wt = tmp.path().join("wt-1");
    let w = repo.create_worktree(&wt, "ccc/task-1", "main").unwrap();
    fs::write(wt.join("NOTES.md"), "from change\n").unwrap();
    git(&wt, &["add", "-f", "NOTES.md"]);
    git(&wt, &["commit", "-q", "-m", "notes"]);
    let a = StackItem {
        id: 1,
        change_id: "c1".into(),
        title: "notes".into(),
        base_rev: w.base_rev,
        head_rev: "ccc/task-1".into(),
    };
    // 人間が本体の作業ディレクトリに同じ名前のファイルを置いている（ignore されている）
    fs::write(tmp.path().join("NOTES.md"), "human\n").unwrap();
    let before = repo.rev("main").unwrap();
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Dirty(_, files) => assert_eq!(files, vec!["NOTES.md".to_string()]),
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);
    assert_eq!(
        fs::read_to_string(tmp.path().join("NOTES.md")).unwrap(),
        "human\n"
    );
}

/// `.gitignore` に `local/` を書いた main と、`files` を足す Change（ignore されていても足す）。
fn ignored_local_setup(name: &str, files: &[&str]) -> (Tmp, Repo, StackItem) {
    let (tmp, repo) = setup(name);
    fs::write(tmp.path().join(".gitignore"), "local/\nwt-*/\n").unwrap();
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "ignore"]);
    let wt = tmp.path().join("wt-1");
    let w = repo.create_worktree(&wt, "ccc/task-1", "main").unwrap();
    for f in files {
        let path = wt.join(f);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "from change\n").unwrap();
        git(&wt, &["add", "-f", f]);
    }
    git(&wt, &["commit", "-q", "-m", "add"]);
    let a = StackItem {
        id: 1,
        change_id: "c1".into(),
        title: "add".into(),
        base_rev: w.base_rev,
        head_rev: "ccc/task-1".into(),
    };
    (tmp, repo, a)
}

/// ignore されたディレクトリ `gcp/local/` は、名前の前の方が同じ `gcp/localdev/` を足すマージを止めない
/// （git の pathspec は `gcp/localdev/x` で `gcp/local/` も返すが、重ならないので数えない）
#[test]
fn merge_ignores_unrelated_ignored_dir_with_same_prefix() {
    let (tmp, repo, a) = ignored_local_setup("merge-prefix", &["gcp/x", "gcp/localdev/x"]);
    fs::create_dir_all(tmp.path().join("gcp/local")).unwrap();
    fs::write(tmp.path().join("gcp/local/secret"), "human\n").unwrap();
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Merged(_) => {}
        o => panic!("{o:?}"),
    }
    assert!(tmp.path().join("gcp/localdev/x").exists());
    assert_eq!(
        fs::read_to_string(tmp.path().join("gcp/local/secret")).unwrap(),
        "human\n"
    );
}

/// 変わるパスを中に持つ ignore されたディレクトリと、変わるパスの下にある管理していないファイルは止める
#[test]
fn merge_stops_on_untracked_dir_overlapping_change() {
    // ignore されたディレクトリ gcp/local/ の下に、マージがファイルを足す
    let (tmp, repo, a) = ignored_local_setup("merge-ignored-dir", &["gcp/x", "gcp/local/f"]);
    fs::create_dir_all(tmp.path().join("gcp/local")).unwrap();
    fs::write(tmp.path().join("gcp/local/other"), "human\n").unwrap();
    let before = repo.rev("main").unwrap();
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Dirty(_, files) => assert_eq!(files, vec!["gcp/local/".to_string()]),
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);

    // マージがファイル d を足すのに、d がディレクトリで中に管理していないファイルがある
    let (tmp, repo, a) = ignored_local_setup("merge-untracked-under", &["gcp/x", "d"]);
    fs::create_dir_all(tmp.path().join("d")).unwrap();
    fs::write(tmp.path().join("d/q"), "human\n").unwrap();
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Dirty(_, files) => assert_eq!(files, vec!["d/q".to_string()]),
        o => panic!("{o:?}"),
    }
}

/// 変わるパスの親の場所に管理していないファイルがある（`a/b` を足すのに `a` がファイル）ときは、
/// 進められないので、エラーにせず未コミットの変更として止める
#[test]
fn merge_stops_on_untracked_file_at_parent_path() {
    let (tmp, repo, a) = ignored_local_setup("merge-parent-file", &["gcp/x", "p/b"]);
    fs::write(tmp.path().join("p"), "human\n").unwrap();
    let before = repo.rev("main").unwrap();
    match repo.merge_into_branch("main", &[a]).unwrap() {
        MergeOutcome::Dirty(_, files) => assert_eq!(files, vec!["p".to_string()]),
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);
    assert_eq!(fs::read_to_string(tmp.path().join("p")).unwrap(), "human\n");
}

#[test]
fn overlaps_compares_by_path_segments() {
    assert!(overlaps("a.txt", "a.txt"));
    assert!(overlaps("gcp/local/", "gcp/local/f"));
    assert!(overlaps("d/q", "d"));
    assert!(!overlaps("gcp/local/", "gcp/localdev/x"));
    assert!(!overlaps("gcp/loc", "gcp/local"));
    assert!(!overlaps("a.txt", "a.txt2"));
}

/// 競合の解消の Epic のブランチ（当て先の最新の上で元の Change を合わせたマージの commit）は、
/// 第 2 親側の元の commit を積まずに、マージの commit の差分だけを積む（衝突しない）
#[test]
fn resolved_change_replays_without_conflict() {
    let (tmp, repo) = setup("resolved");
    let a = task_change(&repo, &tmp, 1, "b.txt", "one\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "two\n");
    assert!(matches!(
        repo.merge_into_branch("main", std::slice::from_ref(&a))
            .unwrap(),
        MergeOutcome::Merged(_)
    ));
    assert!(matches!(
        repo.merge_into_branch("main", std::slice::from_ref(&b))
            .unwrap(),
        MergeOutcome::Conflict(_)
    ));
    // 解消の worktree: 当て先の最新から始めて b を合わせ、直してコミットする
    let wt = tmp.path().join("wt-resolve");
    let w = repo.create_worktree(&wt, "ccc/resolve-2", "main").unwrap();
    let r = Repo::discover(&wt).unwrap();
    assert_eq!(
        r.start_merge("ccc/task-2").unwrap(),
        vec!["b.txt".to_string()]
    );
    fs::write(wt.join("b.txt"), "one\ntwo\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "resolve"]);
    let b2 = StackItem {
        base_rev: w.base_rev,
        head_rev: "ccc/resolve-2".into(),
        ..b
    };
    assert_eq!(
        repo.replay_conflict("main", std::slice::from_ref(&b2))
            .unwrap(),
        None
    );
    assert!(matches!(
        repo.merge_into_branch("main", &[b2]).unwrap(),
        MergeOutcome::Merged(_)
    ));
    assert_eq!(
        fs::read_to_string(tmp.path().join("b.txt")).unwrap(),
        "one\ntwo\n"
    );
}

/// 途中の commit が基準のブランチと衝突しても、Change 全体では衝突しないなら 1 つにまとめて積む
#[test]
fn stepwise_conflict_falls_back_to_whole_change() {
    let (tmp, repo) = setup("whole");
    let wt = tmp.path().join("wt-1");
    let w = repo.create_worktree(&wt, "ccc/task-1", "main").unwrap();
    fs::write(wt.join("b.txt"), "tmp\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "try"]);
    fs::write(wt.join("b.txt"), "x\n").unwrap();
    fs::write(wt.join("a.txt"), "1\n2\n3\n4\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "undo and add"]);
    let a = StackItem {
        id: 1,
        change_id: "c1".into(),
        title: "task 1".into(),
        base_rev: w.base_rev,
        head_rev: "ccc/task-1".into(),
    };
    fs::write(tmp.path().join("b.txt"), "main\n").unwrap();
    git(tmp.path(), &["commit", "-q", "-am", "main side"]);
    assert_eq!(
        repo.replay_conflict("main", std::slice::from_ref(&a))
            .unwrap(),
        None
    );
    let head = branch_with(&repo, "pr-1", std::slice::from_ref(&a));
    assert_eq!(
        repo.commits("main", &head).unwrap().len(),
        1,
        "1 つにまとめる"
    );
    let show = |p: &str| repo.git(&["show", &format!("pr-1:{p}")]).unwrap();
    assert_eq!(show("b.txt"), "main\n");
    assert_eq!(show("a.txt"), "1\n2\n3\n4\n");
    let msg = repo.git(&["log", "-1", "--format=%B", "pr-1"]).unwrap();
    assert!(msg.contains("Ccc-Change: c1"), "{msg}");
}

/// ローカルの git 操作は資格情報のヘルパーを呼ばない（キーチェーンに触れない）。
/// 本物のキーチェーンに触れないよう、全体・システムの git の設定は読ませない。
#[test]
fn local_git_never_calls_credential_helpers() {
    let (tmp, _repo) = setup("cred");
    let dir = tmp.path();
    let marker = dir.join("helper-called");
    let helper = format!(
        "!f() {{ touch '{}'; echo username=u; echo password=p; }}; f",
        marker.display()
    );
    git(dir, &["config", "credential.helper", &helper]);
    let fill = |mut c: Command| {
        use std::io::Write;
        let mut child = c
            .args(["credential", "fill"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"protocol=https\nhost=example.invalid\n\n")
            .unwrap();
        child.wait().unwrap()
    };
    // 比べるため: 普通の git なら、設定したヘルパーが呼ばれる
    let mut plain = Command::new("git");
    plain.current_dir(dir);
    assert!(fill(plain).success());
    assert!(marker.exists(), "普通の git ではヘルパーが呼ばれる");
    fs::remove_file(&marker).unwrap();
    // ccc2 が使う git では呼ばれず、端末でも尋ねずに失敗する
    let st = fill(local_git(dir));
    assert!(!marker.exists(), "ヘルパーが呼ばれた");
    assert!(!st.success());
}

/// ccc2 の外で作られた worktree（サブエージェントのものなど）を見つけ、判定し、ブランチごと消す。
#[test]
fn foreign_worktree_is_listed_judged_and_removed_with_submodule() {
    let (tmp, repo) = setup("foreign");
    // submodule を持つリポジトリにする
    let sub = tmp.path().join("subsrc");
    fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q", "-b", "main"]);
    fs::write(sub.join("s.txt"), "s\n").unwrap();
    git(&sub, &["add", "-A"]);
    git(&sub, &["commit", "-q", "-m", "sub"]);
    let file_ok = ["-c", "protocol.file.allow=always"];
    let mut args = file_ok.to_vec();
    args.extend(["submodule", "add", "-q", sub.to_str().unwrap(), "third/sub"]);
    git(&repo.root, &args);
    git(&repo.root, &["commit", "-q", "-m", "add sub"]);

    // サブエージェントのような worktree（.claude/worktrees/ の下・独自のブランチ）
    let wt = repo.root.join(".claude/worktrees/agent-1");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "worktree-agent-1",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    let mut args = file_ok.to_vec();
    args.extend(["submodule", "update", "--init", "-q"]);
    git(&wt, &args);
    let list = repo.worktrees().unwrap();
    let e = list.iter().find(|e| e.path.ends_with("agent-1")).unwrap();
    assert_eq!(e.branch.as_deref(), Some("worktree-agent-1"));
    assert!(!e.prunable);
    let w = Repo::discover(&wt).unwrap();
    assert!(w.uncommitted().unwrap().is_empty());

    // submodule の中の変更も「コミットされていない変更」に数える
    fs::write(wt.join("third/sub/s.txt"), "changed\n").unwrap();
    assert_eq!(w.uncommitted().unwrap(), vec!["third/sub".to_string()]);
    git(&wt.join("third/sub"), &["checkout", "-q", "--", "s.txt"]);
    // ignore されたものは別に数える
    fs::write(wt.join(".gitignore"), "target/\n").unwrap();
    fs::create_dir_all(wt.join("target")).unwrap();
    fs::write(wt.join("target/x"), "x").unwrap();
    git(&wt, &["add", ".gitignore"]);
    git(&wt, &["commit", "-q", "-m", "ignore"]);
    assert!(w.uncommitted().unwrap().is_empty());
    assert_eq!(w.ignored_files().unwrap(), vec!["target/".to_string()]);

    // ブランチだけにあるコミットは「失われる」。同じ内容を main に入れると失われない扱い
    let lost = w
        .commits_only_in("worktree-agent-1", Some("worktree-agent-1"), &["main"])
        .unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].subject, "ignore");
    git(&repo.root, &["cherry-pick", &lost[0].rev]);
    assert!(
        w.commits_only_in("worktree-agent-1", Some("worktree-agent-1"), &["main"])
            .unwrap()
            .is_empty()
    );

    // submodule があっても、ブランチごと消せる
    repo.remove_worktree_and_branch(&wt, Some("worktree-agent-1"))
        .unwrap();
    assert!(!wt.exists());
    assert!(repo.try_rev("refs/heads/worktree-agent-1").is_none());
    assert!(
        !repo
            .worktrees()
            .unwrap()
            .iter()
            .any(|e| e.path.ends_with("agent-1"))
    );
}

/// 場所が消えて記録だけが残った worktree も片付けられ、ほかのブランチにあるコミットは失われない扱い。
#[test]
fn prunable_worktree_and_commits_on_other_branches() {
    let (tmp, repo) = setup("prunable");
    let wt = tmp.path().join("gone");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "w",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    fs::write(wt.join("c.txt"), "c\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "c"]);
    // 別のブランチ（Epic のブランチなど）にも入っていれば、消しても失われない
    git(&repo.root, &["branch", "keep", "w"]);
    assert!(
        repo.commits_only_in("w", Some("w"), &["main"])
            .unwrap()
            .is_empty()
    );
    git(&repo.root, &["branch", "-D", "keep"]);
    assert_eq!(
        repo.commits_only_in("w", Some("w"), &["main"])
            .unwrap()
            .len(),
        1
    );
    fs::remove_dir_all(&wt).unwrap();
    assert!(
        repo.worktrees()
            .unwrap()
            .iter()
            .any(|e| e.path.ends_with("gone") && e.prunable)
    );
    repo.remove_worktree_and_branch(&wt, Some("w")).unwrap();
    assert!(
        !repo
            .worktrees()
            .unwrap()
            .iter()
            .any(|e| e.path.ends_with("gone"))
    );
    assert!(repo.try_rev("refs/heads/w").is_none());
}

/// フィーチャーブランチが分岐元に入ったかの判定: そのまま・rebase（同じ内容のコミット）・squash・
/// squash のあと同じ所が直された（trailer）場合を入ったとみなし、入っていなければ None
#[test]
fn pr_branch_merge_is_detected_in_every_way() {
    let (tmp, repo) = setup("branch-merge");
    let dir = tmp.path();
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    branch_with(&repo, "ccc/pr-1", std::slice::from_ref(&a));
    branch_with(&repo, "ccc/pr-2", std::slice::from_ref(&b));
    // まだ入っていない
    assert_eq!(repo.branch_merged_into("main", "ccc/pr-1").unwrap(), None);
    // main を別に進めてから、pr-1 を cherry-pick（rebase と同じ: 別のコミットで同じ内容）
    fs::write(dir.join("c.txt"), "c\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "other"]);
    assert_eq!(repo.branch_merged_into("main", "ccc/pr-1").unwrap(), None);
    git(dir, &["cherry-pick", "ccc/pr-1"]);
    assert_eq!(
        repo.branch_merged_into("main", "ccc/pr-1").unwrap(),
        Some(BranchMerge::SameCommits)
    );
    // pr-2 はまだ
    assert_eq!(repo.branch_merged_into("main", "ccc/pr-2").unwrap(), None);
    // 祖先になった（そのままマージ）
    git(dir, &["merge", "-q", "--no-edit", "ccc/pr-2"]);
    assert_eq!(
        repo.branch_merged_into("main", "ccc/pr-2").unwrap(),
        Some(BranchMerge::Ancestor)
    );
    // ブランチが無ければエラー
    assert!(repo.branch_merged_into("main", "ccc/none").is_err());
}

/// 2 つのコミットからなる Change（squash すると patch-id が一致しないので `git cherry` では判定できない）
fn two_commit_change(repo: &Repo, tmp: &Tmp) -> StackItem {
    let wt = tmp.path().join("wt-1");
    let w = repo.create_worktree(&wt, "ccc/task-1", "main").unwrap();
    let r = Repo::discover(&wt).unwrap();
    fs::write(wt.join("a.txt"), "1\n2\n3\n4\n").unwrap();
    assert!(r.commit_all("one", &[]).unwrap());
    fs::write(wt.join("a.txt"), "1\n2\n3\n4\n5\n").unwrap();
    assert!(r.commit_all("two", &[]).unwrap());
    StackItem {
        id: 1,
        change_id: "c1".into(),
        title: "task 1".into(),
        base_rev: w.base_rev,
        head_rev: "ccc/task-1".into(),
    }
}

#[test]
fn squash_merged_pr_branch_is_detected_even_if_edited_later() {
    let (tmp, repo) = setup("branch-squash");
    let dir = tmp.path();
    let a = two_commit_change(&repo, &tmp);
    branch_with(&repo, "ccc/pr-1", &[a]);
    git(dir, &["merge", "-q", "--squash", "ccc/pr-1"]);
    git(dir, &["commit", "-q", "-m", "squashed"]);
    assert_eq!(
        repo.branch_merged_into("main", "ccc/pr-1").unwrap(),
        Some(BranchMerge::Squashed)
    );
    // squash のあと同じ行が直されると内容では判定できないが、trailer が残っていれば入ったとみなす
    let (tmp2, repo2) = setup("branch-squash-edited");
    let dir2 = tmp2.path();
    let a2 = two_commit_change(&repo2, &tmp2);
    branch_with(&repo2, "ccc/pr-1", &[a2]);
    git(dir2, &["merge", "-q", "--squash", "ccc/pr-1"]);
    git(dir2, &["commit", "-q", "-m", "squashed"]);
    fs::write(dir2.join("a.txt"), "1\n2\n3\nfour\nfive\n").unwrap();
    git(dir2, &["commit", "-q", "-am", "edit"]);
    // trailer の無い squash では判定できない
    assert_eq!(repo2.branch_merged_into("main", "ccc/pr-1").unwrap(), None);
    // 別の Change（c1-r1）の trailer には当たらない
    git(
        dir2,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "other\n\nCcc-Change: c1-r1",
        ],
    );
    assert_eq!(repo2.branch_merged_into("main", "ccc/pr-1").unwrap(), None);
    git(
        dir2,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "squashed\n\nCcc-Change: c1",
        ],
    );
    assert_eq!(
        repo2.branch_merged_into("main", "ccc/pr-1").unwrap(),
        Some(BranchMerge::Squashed)
    );
}

/// 開いているブランチは消さない。開いていなければ消す
#[test]
fn delete_branch_keeps_checked_out_branches() {
    let (tmp, repo) = setup("delete-branch");
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    // ccc/task-1 は worktree で開いている
    let e = repo.delete_branch(&a.head_rev).unwrap_err();
    assert!(e.0.contains("開かれている"), "{e}");
    assert!(repo.try_rev("refs/heads/ccc/task-1").is_some());
    branch_with(&repo, "ccc/pr-1", &[a]);
    repo.delete_branch("ccc/pr-1").unwrap();
    assert!(repo.try_rev("refs/heads/ccc/pr-1").is_none());
}

/// PR に出したブランチ P が main に squash でマージされた後、P の上に積んだ C を main の上へ載せ替える。
/// 載せ替えるのは C の分岐の時点より後のコミットだけ（P のコミットとレビューの直しは main から入るので重ねて積まない）
#[test]
fn stacked_branch_is_restacked_after_squash_merge() {
    let (tmp, repo) = setup("restack");
    let dir = tmp.path();
    // P: main から分かれた PR のブランチ（2 コミット）
    git(dir, &["checkout", "-q", "-b", "feat/p"]);
    fs::write(dir.join("a.txt"), "1\n2\n3\np1\n").unwrap();
    git(dir, &["commit", "-q", "-am", "p1"]);
    fs::write(dir.join("a.txt"), "1\n2\n3\np1\np2\n").unwrap();
    git(dir, &["commit", "-q", "-am", "p2"]);
    let fork = repo.rev("feat/p").unwrap(); // C の分岐の時点（PR の時点）
    // C: P の上に積んだブランチ（2 コミット）
    git(dir, &["checkout", "-q", "-b", "feat/c"]);
    fs::write(dir.join("c.txt"), "c1\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "c1"]);
    fs::write(dir.join("b.txt"), "x\nc2\n").unwrap();
    git(dir, &["commit", "-q", "-am", "c2"]);
    // レビューの直しが P に入る（C は分岐の時点のまま）
    git(dir, &["checkout", "-q", "feat/p"]);
    fs::write(dir.join("a.txt"), "1\n2\n3\np1\np2\nfix\n").unwrap();
    git(dir, &["commit", "-q", "-am", "review fix"]);
    // main に squash でマージ（main も別に進んでいる）
    git(dir, &["checkout", "-q", "main"]);
    fs::write(dir.join("d.txt"), "other\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "other"]);
    git(dir, &["merge", "-q", "--squash", "feat/p"]);
    git(dir, &["commit", "-q", "-m", "P (#1)"]);
    assert_eq!(
        repo.branch_merged_into("main", "feat/p").unwrap(),
        Some(BranchMerge::Squashed)
    );
    let old_c = repo.rev("feat/c").unwrap();
    let out = repo
        .restack_branch("feat/c", &fork, "main", "refs/ccc/t/restack/feat-c")
        .unwrap();
    let Restack::Done { old, new, onto } = out else {
        panic!("{out:?}")
    };
    assert_eq!(old, old_c);
    assert_eq!(onto, repo.rev("main").unwrap());
    assert_eq!(repo.rev("feat/c").unwrap(), new);
    // C のコミットの 2 つだけが main の上に載る（P の p1・p2 は重ねない）
    let log = repo.commits("main", "feat/c").unwrap();
    let subjects: Vec<&str> = log.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, vec!["c1", "c2"]);
    let show = |p: &str| repo.git(&["show", &format!("feat/c:{p}")]).unwrap();
    assert_eq!(
        show("a.txt"),
        "1\n2\n3\np1\np2\nfix\n",
        "レビューの直しは main から入る"
    );
    assert_eq!(show("c.txt"), "c1\n");
    assert_eq!(show("d.txt"), "other\n");
    // 古い先頭は戻せるように残る
    assert_eq!(repo.rev("refs/ccc/t/restack/feat-c").unwrap(), old_c);
    // もう一度（分岐の時点が main の先頭）は何もしない
    let again = repo
        .restack_branch("feat/c", "main", "main", "refs/ccc/t/restack/x")
        .unwrap();
    assert_eq!(again, Restack::UpToDate(new));
}

/// 載せ替えで衝突したら何も変えない。cherry-pick の途中にした worktree で直せる
#[test]
fn restack_conflict_changes_nothing_and_can_be_resolved() {
    let (tmp, repo) = setup("restack-conflict");
    let dir = tmp.path();
    let fork = repo.rev("main").unwrap();
    git(dir, &["checkout", "-q", "-b", "feat/c"]);
    fs::write(dir.join("b.txt"), "c\n").unwrap();
    git(dir, &["commit", "-q", "-am", "c"]);
    git(dir, &["checkout", "-q", "main"]);
    fs::write(dir.join("b.txt"), "main\n").unwrap();
    git(dir, &["commit", "-q", "-am", "main side"]);
    let before = repo.rev("feat/c").unwrap();
    match repo
        .restack_branch("feat/c", &fork, "main", "refs/ccc/t/restack/c")
        .unwrap()
    {
        Restack::Conflict(c) => assert_eq!(c.files, vec!["b.txt".to_string()]),
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("feat/c").unwrap(), before);
    assert!(repo.try_rev("refs/ccc/t/restack/c").is_none());
    // 解消の worktree: main の先頭から、C のコミットを積む途中にする
    let wt = tmp.path().join("wt-fix");
    repo.create_worktree(&wt, "ccc/fix", "main").unwrap();
    let r = Repo::discover(&wt).unwrap();
    assert_eq!(
        r.start_cherry_pick(&fork, &before).unwrap(),
        vec!["b.txt".to_string()]
    );
}

/// マージの前のテスト: 一時の worktree で流し、結果と出力の末尾を返す。終わったら worktree を消す
#[test]
fn check_runs_in_a_temporary_worktree() {
    let (tmp, repo) = setup("check");
    let rev = repo.rev("main").unwrap();
    let dir = tmp.path().join("check-wt");
    let ok = repo
        .run_check(
            &rev,
            &dir,
            "cat a.txt",
            std::time::Duration::from_secs(20),
            2,
            &|_| {},
        )
        .unwrap();
    assert!(ok.ok);
    assert_eq!(ok.tail, "2\n3");
    assert!(!dir.exists(), "終わったら消す");
    let bad = repo
        .run_check(
            &rev,
            &dir,
            "cat nothing.txt",
            std::time::Duration::from_secs(20),
            5,
            &|_| {},
        )
        .unwrap();
    assert!(!bad.ok);
    assert!(bad.tail.contains("nothing.txt"), "{}", bad.tail);
    let slow = repo
        .run_check(
            &rev,
            &dir,
            "sleep 5",
            std::time::Duration::from_millis(300),
            5,
            &|_| {},
        )
        .unwrap();
    assert!(!slow.ok);
    assert!(slow.tail.contains("終わらなかった"), "{}", slow.tail);
    assert!(
        repo.worktrees()
            .unwrap()
            .iter()
            .all(|w| !w.path.ends_with("check-wt"))
    );
}

/// #113 の形: Epic のブランチが途中で当て先を取り込み（git merge）、当て先が変えた行をさらに変えた。
/// 記録した分岐の時点（Epic を作った時点）を基準に合わせると衝突に見えるが、実際の分かれ目
/// （merge-base。取り込んだ当て先の先頭）を基準にすれば衝突しない（ふつうの git merge と同じ）。
fn branch_that_took_in_target(name: &str) -> (Tmp, Repo, StackItem) {
    let (tmp, repo) = setup(name);
    // Epic: 分岐の時点から、a.txt の 2 行目を変える（当て先と同じ所）
    let mut c = task_change(&repo, &tmp, 1, "a.txt", "1\nepic\n3\n");
    // 当て先: 同じ行を別の内容に変える（ほかの Epic の成果）
    fs::write(tmp.path().join("a.txt"), "1\nmain\n3\n").unwrap();
    git(tmp.path(), &["commit", "-q", "-am", "main changes line 2"]);
    // Epic のブランチが当て先を取り込み、衝突を直す（当て先の後ろへずらす）
    let wt = tmp.path().join("wt-1");
    let st = Command::new("git")
        .current_dir(&wt)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["merge", "-q", "main"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!st.success(), "取り込みで衝突する");
    fs::write(wt.join("a.txt"), "1\nmain\nepic\n3\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "merge main"]);
    // 取り込んだ後に、当て先と同じ行をさらに変える（#113 の 24 → 25 のずらし）
    fs::write(wt.join("a.txt"), "1\nmain\nepic2\n3\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "renumber"]);
    c.head_rev = repo.rev("ccc/task-1").unwrap();
    (tmp, repo, c)
}

#[test]
fn change_that_took_in_target_merges_with_real_merge_base() {
    let (tmp, repo, c) = branch_that_took_in_target("took-in");
    // 記録した分岐の時点は、当て先の今の先頭とのmerge-base より古い
    let mb = repo.merge_base("main", &c.head_rev).unwrap();
    assert_ne!(mb, c.base_rev);
    assert_eq!(mb, repo.rev("main").unwrap());
    let p = repo
        .prepare_merge("main", std::slice::from_ref(&c))
        .unwrap()
        .expect("実際の分かれ目を基準にすれば衝突しない");
    assert_eq!(
        repo.tree_of(&p.head).unwrap(),
        repo.tree_of(&c.head_rev).unwrap(),
        "Epic のブランチの先頭と同じ中身になる"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
        "1\nmain\n3\n",
        "積み直すだけでは作業ディレクトリは変わらない"
    );
    assert!(!repo.is_merged_into("main", &c).unwrap());
    assert!(
        repo.replay_conflict("main", std::slice::from_ref(&c))
            .unwrap()
            .is_none()
    );
    let MergeOutcome::Merged(merged) = repo
        .merge_into_branch("main", std::slice::from_ref(&c))
        .unwrap()
    else {
        panic!("マージされる");
    };
    assert_eq!(
        repo.tree_of(&merged).unwrap(),
        repo.tree_of(&p.head).unwrap()
    );
    assert!(repo.is_merged_into("main", &c).unwrap());
}

#[test]
fn change_that_took_in_target_still_conflicts_with_newer_target_changes() {
    // 取り込んだ後に当て先がさらに同じ行を変えたら、本当の衝突として返す
    let (tmp, repo, c) = branch_that_took_in_target("took-in-conflict");
    fs::write(tmp.path().join("a.txt"), "1\nmain\nmain2\n3\n").unwrap();
    git(tmp.path(), &["commit", "-q", "-am", "main changes again"]);
    let r = repo
        .prepare_merge("main", std::slice::from_ref(&c))
        .unwrap();
    let conflict = r.expect_err("本当の衝突");
    assert_eq!(conflict.files, vec!["a.txt".to_string()]);
}
