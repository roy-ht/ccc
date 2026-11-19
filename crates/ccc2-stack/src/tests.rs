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
    match repo
        .merge_into_branch("main", std::slice::from_ref(&c), "m")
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
        .merge_into_branch("dev", std::slice::from_ref(&a), "m")
        .unwrap();
    assert!(matches!(out, MergeOutcome::Merged(_)));
    assert_eq!(repo.rev("main").unwrap(), main, "main は変わらない");
    assert!(repo.is_merged_into("dev", &a).unwrap());
    assert!(repo.merge_into_branch("nope", &[a], "m").is_err());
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
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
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
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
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
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
        MergeOutcome::Dirty(_, files) => assert_eq!(files, vec!["gcp/local/".to_string()]),
        o => panic!("{o:?}"),
    }
    assert_eq!(repo.rev("main").unwrap(), before);

    // マージがファイル d を足すのに、d がディレクトリで中に管理していないファイルがある
    let (tmp, repo, a) = ignored_local_setup("merge-untracked-under", &["gcp/x", "d"]);
    fs::create_dir_all(tmp.path().join("d")).unwrap();
    fs::write(tmp.path().join("d/q"), "human\n").unwrap();
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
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
    match repo.merge_into_branch("main", &[a], "m").unwrap() {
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

/// 競合の解消の Epic のブランチ（統合ツリーの上で元の Change を合わせたマージの commit）は、
/// 第 2 親側の元の commit を積まずに、マージの commit の差分だけを積む（衝突しない）
#[test]
fn resolved_change_replays_without_conflict() {
    let (tmp, repo) = setup("resolved");
    let a = task_change(&repo, &tmp, 1, "b.txt", "one\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "two\n");
    let integ = repo
        .build_integration("main", &[a.clone(), b.clone()], &integration_ref("t"))
        .unwrap();
    assert!(integ.results[1].1.is_err(), "b は a と衝突する");
    // 解消の worktree: 統合ツリーから始めて b を合わせ、直してコミットする
    let wt = tmp.path().join("wt-resolve");
    let w = repo
        .create_worktree(&wt, "ccc/resolve-2", &integration_ref("t"))
        .unwrap();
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
    let integ = repo
        .build_integration("main", &[a.clone(), b2.clone()], &integration_ref("t"))
        .unwrap();
    assert!(integ.results.iter().all(|r| r.1.is_ok()));
    // 同じ組を基準のブランチへ積み直しても衝突しない
    assert_eq!(
        repo.replay_conflict("main", &[a.clone(), b2.clone()])
            .unwrap(),
        None
    );
    assert!(matches!(
        repo.merge_into_branch("main", &[a, b2], "m").unwrap(),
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
    let head = repo
        .build_bundle_branch("main", "pr-1", std::slice::from_ref(&a))
        .unwrap();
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

/// PR 用ブランチが基準のブランチに入ったかの判定: そのまま・rebase（同じ内容のコミット）・squash・
/// squash のあと同じ所が直された（trailer）場合を入ったとみなし、入っていなければ None
#[test]
fn pr_branch_merge_is_detected_in_every_way() {
    let (tmp, repo) = setup("branch-merge");
    let dir = tmp.path();
    let a = task_change(&repo, &tmp, 1, "a.txt", "1\n2\n3\n4\n");
    let b = task_change(&repo, &tmp, 2, "b.txt", "y\n");
    repo.build_bundle_branch("main", "ccc/pr-1", std::slice::from_ref(&a))
        .unwrap();
    repo.build_bundle_branch("main", "ccc/pr-2", std::slice::from_ref(&b))
        .unwrap();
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
    repo.build_bundle_branch("main", "ccc/pr-1", &[a]).unwrap();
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
    repo2
        .build_bundle_branch("main", "ccc/pr-1", &[a2])
        .unwrap();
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
    repo.build_bundle_branch("main", "ccc/pr-1", &[a]).unwrap();
    repo.delete_branch("ccc/pr-1").unwrap();
    assert!(repo.try_rev("refs/heads/ccc/pr-1").is_none());
}
