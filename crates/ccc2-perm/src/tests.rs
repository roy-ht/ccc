use super::*;
use std::fs;
use std::path::PathBuf;

fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

#[test]
fn new_dirs_and_files_are_owner_only() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("a/b/c");
    create_dir_all(&d).unwrap();
    for p in ["a", "a/b", "a/b/c"] {
        assert_eq!(mode(&t.path().join(p)), 0o700, "{p}");
    }
    let f = d.join("x.json");
    write(&f, "{}").unwrap();
    assert_eq!(mode(&f), 0o600);
    assert_eq!(fs::read_to_string(&f).unwrap(), "{}");

    let log = d.join("x.log");
    {
        let mut a = append(&log).unwrap();
        a.write_all(b"1\n").unwrap();
    }
    {
        let mut a = append(&log).unwrap();
        a.write_all(b"2\n").unwrap();
    }
    assert_eq!(mode(&log), 0o600);
    assert_eq!(fs::read_to_string(&log).unwrap(), "1\n2\n");

    let o = d.join("o.bin");
    options().create(true).write(true).open(&o).unwrap();
    assert_eq!(mode(&o), 0o600);
}

#[test]
fn writing_an_open_file_closes_it_but_keeps_the_owner_bits() {
    let t = tempfile::tempdir().unwrap();
    let f = t.path().join("run.sh");
    fs::write(&f, "old").unwrap();
    chmod(&f, 0o755);
    write(&f, "new").unwrap();
    assert_eq!(mode(&f), 0o700);
    let log = t.path().join("a.log");
    fs::write(&log, "").unwrap();
    chmod(&log, 0o644);
    append(&log).unwrap();
    assert_eq!(mode(&log), 0o600);
}

#[test]
fn create_private_dir_closes_an_existing_dir() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("acc");
    fs::create_dir(&d).unwrap();
    chmod(&d, 0o755);
    create_private_dir(&d).unwrap();
    assert_eq!(mode(&d), 0o700);
}

#[test]
fn sqlite_side_files_follow_the_main_file() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("board.db");
    prepare_sqlite(&db).unwrap();
    assert_eq!(mode(&db), 0o600);
    assert_eq!(fs::metadata(&db).unwrap().len(), 0);
    // 既にある 0644 の本体と -wal・-shm を閉じる
    let old = t.path().join("chat.db");
    for s in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{s}", old.display()));
        fs::write(&p, "x").unwrap();
        chmod(&p, 0o644);
    }
    prepare_sqlite(&old).unwrap();
    for s in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{s}", old.display()));
        assert_eq!(mode(&p), 0o600, "{s}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "x");
    }
}

/// `accounts/<ID>/` の形を作り、権限を開いておく。
fn open_layout(root: &Path) -> PathBuf {
    let acc = root.join("accounts/a1");
    let wt = acc.join("worktrees/repo-abc123/epic-1");
    fs::create_dir_all(wt.join("src")).unwrap();
    fs::create_dir_all(acc.join("logs")).unwrap();
    fs::create_dir_all(acc.join("claude/plugins/p/bin")).unwrap();
    fs::write(acc.join("board.db"), "").unwrap();
    fs::write(acc.join("board.db-wal"), "").unwrap();
    fs::write(acc.join("logs/epic-1.txt"), "").unwrap();
    fs::write(acc.join("claude/plugins/p/bin/run.sh"), "").unwrap();
    fs::write(root.join("config.json"), "{}").unwrap();
    fs::write(wt.join(".git"), "gitdir: x").unwrap();
    fs::write(wt.join("src/main.rs"), "").unwrap();
    for p in [
        root.to_path_buf(),
        root.join("accounts"),
        acc.clone(),
        acc.join("logs"),
        acc.join("worktrees"),
        acc.join("worktrees/repo-abc123"),
        wt.clone(),
        wt.join("src"),
        acc.join("claude"),
        acc.join("claude/plugins"),
        acc.join("claude/plugins/p"),
        acc.join("claude/plugins/p/bin"),
    ] {
        chmod(&p, 0o755);
    }
    for p in [
        acc.join("board.db"),
        acc.join("board.db-wal"),
        acc.join("logs/epic-1.txt"),
        root.join("config.json"),
        wt.join(".git"),
        wt.join("src/main.rs"),
    ] {
        chmod(&p, 0o644);
    }
    chmod(&acc.join("claude/plugins/p/bin/run.sh"), 0o755);
    acc
}

#[test]
fn sweep_closes_the_data_root_but_not_worktree_contents() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("home");
    let acc = open_layout(&root);
    let wt = acc.join("worktrees/repo-abc123/epic-1");

    let r = sweep_data_root(&root);
    assert_eq!(r.error_count, 0, "{:?}", r.errors);

    for d in [
        root.clone(),
        root.join("accounts"),
        acc.clone(),
        acc.join("logs"),
        acc.join("worktrees"),
        acc.join("worktrees/repo-abc123"),
    ] {
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    for f in [
        acc.join("board.db"),
        acc.join("board.db-wal"),
        acc.join("logs/epic-1.txt"),
        root.join("config.json"),
    ] {
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    // 本人の実行の権限は残す
    assert_eq!(mode(&acc.join("claude/plugins/p/bin/run.sh")), 0o700);
    // worktree はそのディレクトリも中身も変えない
    assert_eq!(mode(&wt), 0o755);
    assert_eq!(mode(&wt.join("src")), 0o755);
    assert_eq!(mode(&wt.join("src/main.rs")), 0o644);
    assert_eq!(mode(&wt.join(".git")), 0o644);

    // 2 回目は何も変えない
    let again = sweep_data_root(&root);
    assert_eq!(again.changed, 0);
    assert_eq!(again.seen, r.seen);
}

#[test]
fn sweep_does_not_follow_symlinks() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("home");
    let acc = open_layout(&root);
    // データの場所の外（Project の作業ディレクトリの代わり）
    let outside = t.path().join("project");
    fs::create_dir_all(outside.join("sub")).unwrap();
    fs::write(outside.join("sub/a.txt"), "").unwrap();
    chmod(&outside, 0o755);
    chmod(&outside.join("sub"), 0o755);
    chmod(&outside.join("sub/a.txt"), 0o644);
    std::os::unix::fs::symlink(&outside, acc.join("link-dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("sub/a.txt"), acc.join("link-file")).unwrap();

    sweep_data_root(&root);
    assert_eq!(mode(&outside), 0o755);
    assert_eq!(mode(&outside.join("sub")), 0o755);
    assert_eq!(mode(&outside.join("sub/a.txt")), 0o644);
    assert_eq!(mode(&acc), 0o700);
}

#[test]
fn sweep_skips_a_git_worktree_found_elsewhere() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("home");
    let wt = root.join("accounts/a1/main/other-wt");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), "gitdir: x").unwrap();
    fs::write(wt.join("a.txt"), "").unwrap();
    chmod(&wt, 0o755);
    chmod(&wt.join("a.txt"), 0o644);
    sweep_data_root(&root);
    assert_eq!(mode(&wt), 0o755);
    assert_eq!(mode(&wt.join("a.txt")), 0o644);
}

#[test]
fn sweep_of_a_missing_root_is_empty() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(
        sweep_data_root(&t.path().join("none")),
        SweepReport::default()
    );
}

#[test]
fn sweep_does_not_enter_an_account_workspace() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("home");
    let ws = root.join("accounts/a1/workspace");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("a.txt"), "").unwrap();
    chmod(&ws.join("a.txt"), 0o644);
    chmod(&ws, 0o755);
    sweep_data_root(&root);
    assert_eq!(mode(&ws), 0o755);
    assert_eq!(mode(&ws.join("a.txt")), 0o644);
}
