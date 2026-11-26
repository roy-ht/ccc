//! ccc2 が commit-tree で作るコミットの署名を確かめる。
//!
//! - git の設定で commit.gpgsign が true なら、人間が見るブランチに入るコミット
//!   （PR 用ブランチ・分岐元のブランチへのマージ）に `-S` で署名する
//! - 統合ツリーと、試しの積み直し（replay_conflict）には署名しない（gpg を呼ばない）
//! - commit.gpgsign が無い・false なら署名しない
//! - 署名できなければ、署名なしのコミットを作らずに理由の分かる失敗にする
//! - gpg は端末から切り離して呼び（GPG_TTY も渡さない）、終わらなければ時間切れで止める
//!
//! 偽の gpg（と ssh-keygen）を使う。人間の git の設定を読まないよう、HOME と GIT_CONFIG_GLOBAL を
//! テスト用に切り替える。プロセス全体の環境変数を変えるので、ほかのテストと別のプロセス（このファイル）で、
//! 1 つのテスト関数の中で順に動かす。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ccc2_stack::{MergeOutcome, Repo, StackItem};

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn raw_commit(dir: &Path, rev: &str) -> String {
    git_out(dir, &["cat-file", "commit", rev])
}

fn signed(dir: &Path, rev: &str) -> bool {
    raw_commit(dir, rev).contains("\ngpgsig ")
}

/// テストの準備に使う git（名前は決め打ちで、署名しない。ccc2 がするコミットではない）。
fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=setup",
            "-c",
            "user.email=setup@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// 偽の gpg の呼ばれた回数（呼ばれるたびに 1 行書く）。
fn calls(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

/// main と、Change にするブランチ（2 つ）を持つリポジトリ。
struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: Repo,
    items: Vec<StackItem>,
}

fn make(local: &[(&str, &str)]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    let base = git_out(&root, &["rev-parse", "HEAD"]).trim().to_string();
    let mut items = vec![];
    for i in 1..=2 {
        git(
            &root,
            &["checkout", "-q", "-b", &format!("change-{i}"), "main"],
        );
        std::fs::write(root.join(format!("c{i}.txt")), "x\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", &format!("change {i}")]);
        items.push(StackItem {
            id: i,
            change_id: format!("c{i}"),
            title: format!("change {i}"),
            base_rev: base.clone(),
            head_rev: format!("change-{i}"),
        });
    }
    git(&root, &["checkout", "-q", "main"]);
    for (k, v) in local {
        git(&root, &["config", k, v]);
    }
    let repo = Repo::discover(&root).unwrap();
    Fixture {
        _dir: dir,
        root,
        repo,
        items,
    }
}

/// 全体の git の設定を書く（名前と、偽の gpg を使う署名の設定に `extra` を足す）。
fn set_global(path: &Path, extra: &str) {
    std::fs::write(
        path,
        format!("[user]\n\tname = Signer\n\temail = signer@example.invalid\n{extra}"),
    )
    .unwrap();
}

fn gpg_config(gpg: &Path, sign: &str) -> String {
    format!(
        "\tsigningkey = fake-key\n[commit]\n\tgpgsign = {sign}\n[gpg]\n\tprogram = {}\n",
        gpg.display()
    )
}

#[test]
fn commit_tree_signs_only_branches_humans_see() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let global = h.join("gitconfig");
    // SAFETY: このプロセスのテストはこの関数だけで、ほかのスレッドは環境変数を読んでいない
    unsafe {
        std::env::set_var("HOME", h);
        std::env::set_var("XDG_CONFIG_HOME", h);
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        // ccc2 が gpg に渡さないことを確かめる
        std::env::set_var("GPG_TTY", "/dev/ttys999");
        for k in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "CCC2_SIGN_TIMEOUT_SECS",
        ] {
            std::env::remove_var(k);
        }
    }

    // 偽の gpg: 呼ばれたら引数を記録し、GPG_TTY が渡っていたり端末を開けたりしたら失敗する
    let log = h.join("gpg.log");
    let gpg = h.join("fake-gpg");
    script(
        &gpg,
        &format!(
            "echo \"$*\" >> '{log}'\n\
             cat >/dev/null\n\
             if [ -n \"$GPG_TTY\" ]; then echo \"GPG_TTY is set: $GPG_TTY\" >&2; exit 4; fi\n\
             if (exec 3</dev/tty) 2>/dev/null; then echo 'has a terminal' >&2; exit 5; fi\n\
             echo '[GNUPG:] SIG_CREATED ' >&2\n\
             printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nfake\\n-----END PGP SIGNATURE-----\\n'\n",
            log = log.display()
        ),
    );

    // 1. commit.gpgsign = true
    set_global(&global, &gpg_config(&gpg, "true"));
    let f = make(&[]);
    // 試しの積み直し: 署名しない（gpg を呼ばない）
    assert!(f.repo.replay_conflict("main", &f.items).unwrap().is_none());
    assert_eq!(calls(&log), 0, "試しの積み直しで gpg を呼んだ");
    // 当て先への積み直し: 積み直したコミットすべてに署名する
    let head = f
        .repo
        .prepare_merge("main", &f.items)
        .and_then(|p| {
            p.map(|p| p.head)
                .map_err(|c| ccc2_stack::GitError(c.to_string()))
        })
        .unwrap();
    assert!(signed(&f.root, &head));
    assert!(signed(&f.root, &format!("{head}^")));
    assert_eq!(calls(&log), 2);
    // 鍵は user.signingkey のまま
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .all(|l| l.contains("fake-key")),
    );
    // 当て先のブランチへのマージ: 積み直したコミットに署名する（マージのコミットは作らない）
    let merged = match f.repo.merge_into_branch("main", &f.items[..1]).unwrap() {
        MergeOutcome::Merged(rev) => rev,
        other => panic!("マージできない: {other:?}"),
    };
    assert!(signed(&f.root, &merged), "積み直したコミットに署名が無い");
    assert_eq!(calls(&log), 3);

    // 2. commit.gpgsign が false（リポジトリの設定で全体の true を打ち消す）・無い → 署名しない
    for (local, global_extra) in [
        (vec![("commit.gpgsign", "false")], gpg_config(&gpg, "true")),
        (vec![], format!("[gpg]\n\tprogram = {}\n", gpg.display())),
    ] {
        set_global(&global, &global_extra);
        let f = make(&local);
        let head = f
            .repo
            .prepare_merge("main", &f.items)
            .and_then(|p| {
                p.map(|p| p.head)
                    .map_err(|c| ccc2_stack::GitError(c.to_string()))
            })
            .unwrap();
        assert!(!signed(&f.root, &head));
        let MergeOutcome::Merged(merged) = f.repo.merge_into_branch("main", &f.items[..1]).unwrap()
        else {
            panic!("マージできない");
        };
        assert!(!signed(&f.root, &merged));
        assert_eq!(calls(&log), 3, "署名しない設定で gpg を呼んだ");
    }

    // 3. 署名に失敗する → 理由の分かる失敗。署名なしのコミット・参照の変更を残さない
    let bad = h.join("bad-gpg");
    script(
        &bad,
        "cat >/dev/null\necho 'gpg: signing failed: No secret key' >&2\nexit 2\n",
    );
    set_global(&global, &gpg_config(&bad, "true"));
    let f = make(&[]);
    let main_before = f.repo.rev("main").unwrap();
    let e = f
        .repo
        .prepare_merge("main", &f.items)
        .and_then(|p| {
            p.map(|p| p.head)
                .map_err(|c| ccc2_stack::GitError(c.to_string()))
        })
        .unwrap_err()
        .to_string();
    assert!(e.contains("署名できません"), "{e}");
    assert!(e.contains("No secret key"), "{e}");
    assert!(
        f.repo.try_rev("refs/heads/pr-1").is_none(),
        "失敗したのにブランチができた"
    );
    let e = f
        .repo
        .merge_into_branch("main", &f.items[..1])
        .unwrap_err()
        .to_string();
    assert!(e.contains("No secret key"), "{e}");
    assert_eq!(
        f.repo.rev("main").unwrap(),
        main_before,
        "失敗したのに main が進んだ"
    );
    // 試しの積み直しは署名しないので、できる
    assert!(f.repo.replay_conflict("main", &f.items).unwrap().is_none());

    // 4. 入力を待って終わらない gpg → 時間切れで止めて失敗にする
    let slow = h.join("slow-gpg");
    script(&slow, "cat >/dev/null\nsleep 30\n");
    set_global(&global, &gpg_config(&slow, "true"));
    // SAFETY: 上と同じ
    unsafe { std::env::set_var("CCC2_SIGN_TIMEOUT_SECS", "1") };
    let f = make(&[]);
    let t = Instant::now();
    let e = f
        .repo
        .prepare_merge("main", &f.items)
        .and_then(|p| {
            p.map(|p| p.head)
                .map_err(|c| ccc2_stack::GitError(c.to_string()))
        })
        .unwrap_err()
        .to_string();
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "時間切れで止まらない"
    );
    assert!(e.contains("1 秒待っても署名が終わりませんでした"), "{e}");
    assert!(f.repo.try_rev("refs/heads/pr-1").is_none());
    // SAFETY: 上と同じ
    unsafe { std::env::remove_var("CCC2_SIGN_TIMEOUT_SECS") };

    // 5. ssh の署名（gpg.format = ssh）も設定のまま git に任せる
    let ssh = h.join("fake-ssh-keygen");
    // git は `ssh-keygen -Y sign -n git -f <鍵> <ファイル>` と呼び、<ファイル>.sig を読む
    script(
        &ssh,
        "for a; do f=\"$a\"; done\n\
         printf -- '-----BEGIN SSH SIGNATURE-----\\nfake\\n-----END SSH SIGNATURE-----\\n' > \"$f.sig\"\n",
    );
    let key = h.join("id_fake.pub");
    std::fs::write(&key, "ssh-ed25519 AAAAfake fake\n").unwrap();
    set_global(
        &global,
        &format!(
            "\tsigningkey = {}\n[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n[gpg \"ssh\"]\n\tprogram = {}\n",
            key.display(),
            ssh.display()
        ),
    );
    let f = make(&[]);
    let head = f
        .repo
        .prepare_merge("main", &f.items)
        .and_then(|p| {
            p.map(|p| p.head)
                .map_err(|c| ccc2_stack::GitError(c.to_string()))
        })
        .unwrap();
    assert!(
        raw_commit(&f.root, &head).contains("gpgsig -----BEGIN SSH SIGNATURE-----"),
        "{}",
        raw_commit(&f.root, &head)
    );
}
