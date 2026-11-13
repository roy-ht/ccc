//! ccc2 がするコミット（commit と commit-tree）の作者・コミッターの名前とメールを確かめる。
//!
//! - git の設定（user.name / user.email）があればその名前とメール
//! - 無いものだけ `ccc2` / `ccc2@localhost`（名前とメールは別々に判定する）
//! - 署名の設定（commit.gpgsign）は commit と、PR 用ブランチの commit-tree に効く
//!
//! 人間の git の設定を読まないよう、HOME と GIT_CONFIG_GLOBAL をテスト用に切り替える。
//! プロセス全体の環境変数を変えるので、ほかのテストと別のプロセス（このファイル）で、
//! 1 つのテスト関数の中で順に動かす。

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use ccc2_stack::{FALLBACK_EMAIL, FALLBACK_NAME, Repo, StackItem, integration_ref};

/// 作者の名前・メール、コミッターの名前・メール。
#[derive(Debug, PartialEq)]
struct Ident {
    author: (String, String),
    committer: (String, String),
}

fn pair(name: &str, email: &str) -> (String, String) {
    (name.to_string(), email.to_string())
}

fn ident(dir: &Path, rev: &str) -> Ident {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["log", "-1", "--format=%an%x1f%ae%x1f%cn%x1f%ce", rev])
        .output()
        .unwrap();
    assert!(out.status.success());
    let s = String::from_utf8_lossy(&out.stdout);
    let v: Vec<&str> = s.trim_end().split('\x1f').collect();
    Ident {
        author: pair(v[0], v[1]),
        committer: pair(v[2], v[3]),
    }
}

fn raw_commit(dir: &Path, rev: &str) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["cat-file", "commit", rev])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// テストの準備に使う git（名前は決め打ち。ccc2 がするコミットではない）。
fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=setup",
            "-c",
            "user.email=setup@example.invalid",
        ])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

/// 全体の git の設定（GIT_CONFIG_GLOBAL のファイル）を書き換える。
fn set_global(path: &Path, content: &str) {
    std::fs::write(path, content).unwrap();
}

/// commit_all（commit）・build_integration（commit-tree、作者も決める）・
/// build_bundle_branch（commit-tree、作者は元のコミットから引き継ぐ）の結果。
struct Made {
    dir: tempfile::TempDir,
    /// commit_all でできたコミット
    task: String,
    /// 統合ツリーのコミット
    integration: String,
    /// 人間（original）が作ったコミットを積み直したコミット
    bundle: String,
}

/// リポジトリを作り、`local` の設定（リポジトリの設定）を足して、ccc2 のコミットを作る。
fn make(local: &[(&str, &str)]) -> Made {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    for (k, v) in local {
        git(&root, &["config", k, v]);
    }
    let repo = Repo::discover(&root).unwrap();

    // commit_all（worktree の中で。worktree から見える設定を使う）
    let wt = dir.path().join("wt");
    let w = repo.create_worktree(&wt, "ccc/task-1", "main").unwrap();
    std::fs::write(wt.join("b.txt"), "x\n").unwrap();
    assert!(
        Repo::discover(&wt)
            .unwrap()
            .commit_all("task 1", &[])
            .unwrap()
    );
    let task = repo.rev("ccc/task-1").unwrap();

    // 人間が作ったコミット（作者を引き継ぐか確かめる）
    git(&root, &["checkout", "-q", "-b", "human", "main"]);
    std::fs::write(root.join("c.txt"), "y\n").unwrap();
    git(&root, &["add", "-A"]);
    Command::new("git")
        .current_dir(&root)
        .args([
            "-c",
            "user.name=original",
            "-c",
            "user.email=original@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "human",
        ])
        .status()
        .unwrap();
    git(&root, &["checkout", "-q", "main"]);

    let item = |id: i64, head: &str| StackItem {
        id,
        change_id: format!("c{id}"),
        title: format!("change {id}"),
        base_rev: w.base_rev.clone(),
        head_rev: head.to_string(),
    };
    let integ = repo
        .build_integration("main", &[item(1, "ccc/task-1")], &integration_ref("t"))
        .unwrap();
    let bundle = repo
        .build_bundle_branch("main", "pr-1", &[item(2, "human")])
        .unwrap();
    Made {
        dir,
        task,
        integration: integ.head,
        bundle,
    }
}

#[test]
fn ccc2_commits_use_the_git_config_identity() {
    let home = tempfile::tempdir().unwrap();
    let global = home.path().join("gitconfig");
    set_global(&global, "");
    // SAFETY: このプロセスのテストはこの関数だけで、ほかのスレッドは環境変数を読んでいない
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", home.path());
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for k in [
            "EMAIL",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
        ] {
            std::env::remove_var(k);
        }
    }
    let original = pair("original", "original@example.invalid");

    // 1. 全体の設定に名前とメールがある → その名前とメール
    set_global(
        &global,
        "[user]\n\tname = Human Name\n\temail = human@example.invalid\n",
    );
    let m = make(&[]);
    let human = pair("Human Name", "human@example.invalid");
    let all_human = Ident {
        author: human.clone(),
        committer: human.clone(),
    };
    let p = &m.dir.path().join("repo");
    assert_eq!(ident(p, &m.task), all_human, "commit");
    assert_eq!(ident(p, &m.integration), all_human, "commit-tree");
    assert_eq!(
        ident(p, &m.bundle),
        Ident {
            author: original.clone(),
            committer: human,
        },
        "commit-tree（作者を引き継ぐ）"
    );

    // 2. 設定が無い → ccc2 <ccc2@localhost>
    set_global(&global, "");
    let m = make(&[]);
    let fb = pair(FALLBACK_NAME, FALLBACK_EMAIL);
    let all_fb = Ident {
        author: fb.clone(),
        committer: fb.clone(),
    };
    let p = &m.dir.path().join("repo");
    assert_eq!(ident(p, &m.task), all_fb, "commit");
    assert_eq!(ident(p, &m.integration), all_fb, "commit-tree");
    assert_eq!(
        ident(p, &m.bundle),
        Ident {
            author: original,
            committer: fb,
        },
        "commit-tree（作者を引き継ぐ）"
    );

    // 3. 名前だけある → 名前は設定、メールは ccc2@localhost
    set_global(&global, "[user]\n\tname = Only Name\n");
    let m = make(&[]);
    let mixed = pair("Only Name", FALLBACK_EMAIL);
    let all_mixed = Ident {
        author: mixed.clone(),
        committer: mixed.clone(),
    };
    let p = &m.dir.path().join("repo");
    assert_eq!(ident(p, &m.task), all_mixed, "commit");
    assert_eq!(ident(p, &m.integration), all_mixed, "commit-tree");
    assert_eq!(ident(p, &m.bundle).committer, mixed);

    // 4. メールだけある → 名前は ccc2、メールは設定
    set_global(&global, "[user]\n\temail = only@example.invalid\n");
    let m = make(&[]);
    let mixed = pair(FALLBACK_NAME, "only@example.invalid");
    let all_mixed = Ident {
        author: mixed.clone(),
        committer: mixed.clone(),
    };
    let p = &m.dir.path().join("repo");
    assert_eq!(ident(p, &m.task), all_mixed, "commit");
    assert_eq!(ident(p, &m.integration), all_mixed, "commit-tree");
    assert_eq!(ident(p, &m.bundle).committer, mixed);

    // 5. リポジトリの設定（worktree から見える）にある → その名前とメール
    set_global(&global, "");
    let m = make(&[
        ("user.name", "Repo Name"),
        ("user.email", "repo@example.invalid"),
    ]);
    let repo_id = pair("Repo Name", "repo@example.invalid");
    let all_repo = Ident {
        author: repo_id.clone(),
        committer: repo_id,
    };
    let p = &m.dir.path().join("repo");
    assert_eq!(ident(p, &m.task), all_repo, "commit");
    assert_eq!(ident(p, &m.integration), all_repo, "commit-tree");

    // 6. 署名の設定（commit.gpgsign）は外さない: 偽の gpg で署名させ、署名が付くことを確かめる
    let gpg = home.path().join("fake-gpg");
    std::fs::write(
        &gpg,
        "#!/bin/sh\ncat >/dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\n\
         printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nfake\\n-----END PGP SIGNATURE-----\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&gpg, std::fs::Permissions::from_mode(0o755)).unwrap();
    set_global(
        &global,
        &format!(
            "[user]\n\tname = Signer\n\temail = signer@example.invalid\n\tsigningkey = fake\n\
             [commit]\n\tgpgsign = true\n[gpg]\n\tprogram = {}\n",
            gpg.display()
        ),
    );
    let m = make(&[]);
    let p = &m.dir.path().join("repo");
    assert!(
        raw_commit(p, &m.task).contains("gpgsig"),
        "commit に署名が無い"
    );
    // commit-tree は、人間が見るブランチに入るもの（PR 用ブランチなど）だけ -S で署名する。
    // 統合ツリーには署名しない（詳しくは tests/commit_signing.rs）
    assert!(
        raw_commit(p, &m.bundle).contains("gpgsig"),
        "PR 用ブランチのコミットに署名が無い"
    );
    assert!(!raw_commit(p, &m.integration).contains("gpgsig"));
    assert_eq!(
        ident(p, &m.task).author,
        pair("Signer", "signer@example.invalid")
    );
}
