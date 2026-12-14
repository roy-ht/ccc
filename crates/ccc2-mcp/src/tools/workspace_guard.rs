//! workspace の中身を git に入れない確かめ（暗号化 workspace の段 3。docs/ccc2-secure-workspace.md 7 章）。
//!
//! workspace を使う Epic の Agent が report_done するときに、worktree の差分（基準のコミットからの追加・変更の
//! ファイル。コミット済みも未コミットも、まだ git に入れていないファイルも）の中身が、workspace の中のファイルと
//! 同じでないかを見る。同じものがあれば report_done を断り、ファイルの対を示す。
//!
//! - 中身の比べ方: 大きさとハッシュ（64 ビット）で候補を絞り、最後にバイト列そのものを比べる（取り違えない）
//! - 上限: workspace のファイルは `Limits` の数・大きさまで（越えた分は飛ばし、飛ばしたことを返す）
//! - 小さすぎるファイル（`min_file_bytes` 未満。空のファイルなど）は偶然に同じになりやすいので比べない
//! - worktree の中に workspace のパス（の中）を指すシンボリックリンクがあれば、それも断る
//! - workspace が閉じている（無い・空）なら確かめられないので、その旨を返して通す

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

/// 比べる範囲の上限。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// これより大きいファイルは比べない（workspace の側も worktree の側も）
    pub max_file_bytes: u64,
    /// workspace の中で見るファイルの数（越えた分は飛ばす）
    pub max_files: usize,
    /// これより小さいファイルは比べない（偶然に同じになりやすいため）
    pub min_file_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 64 * 1024 * 1024,
            max_files: 20_000,
            min_file_bytes: 16,
        }
    }
}

/// macOS がボリュームの根に作るもの（利用者のデータではないので見ない）。
const VOLUME_META: &[&str] = &[
    ".Spotlight-V100",
    ".fseventsd",
    ".Trashes",
    ".TemporaryItems",
];

/// workspace の中のファイルの一覧（大きさとハッシュで引く）。
#[derive(Debug, Default)]
pub(crate) struct Index {
    by_key: HashMap<(u64, u64), Vec<PathBuf>>,
    /// 見たファイルの数
    pub files: usize,
    /// 大きすぎて飛ばしたファイルの数
    pub skipped_large: usize,
    /// 数の上限に届いて、残りを見なかった
    pub truncated: bool,
    /// workspace が閉じている（ディレクトリが無いか空）
    pub closed: bool,
}

/// ファイルの中身のハッシュ（読めなければ None）。
fn hash_file(p: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        buf[..n].hash(&mut h);
    }
    Some(h.finish())
}

/// 2 つのファイルの中身がバイト列として同じか。
fn same_bytes(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// workspace の中を見て、ファイルの一覧を作る（シンボリックリンクはたどらない）。
pub(crate) fn index_workspace(root: &Path, lim: &Limits) -> Index {
    let mut idx = Index::default();
    let empty = std::fs::read_dir(root)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);
    if empty {
        idx.closed = true;
        return idx;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let p = ent.path();
            if dir == root
                && VOLUME_META
                    .iter()
                    .any(|m| ent.file_name().to_str() == Some(*m))
            {
                continue;
            }
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if idx.files >= lim.max_files {
                idx.truncated = true;
                return idx;
            }
            let Ok(meta) = ent.metadata() else { continue };
            let len = meta.len();
            if len > lim.max_file_bytes {
                idx.skipped_large += 1;
                continue;
            }
            idx.files += 1;
            if len < lim.min_file_bytes {
                continue;
            }
            if let Some(h) = hash_file(&p) {
                idx.by_key.entry((len, h)).or_default().push(p);
            }
        }
    }
    idx
}

/// 確かめた結果。
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Finding {
    /// 中身が同じ（worktree の中のパス, workspace の中のパス）
    pub copies: Vec<(String, PathBuf)>,
    /// workspace を指すシンボリックリンク（worktree の中のパス, リンクの先）
    pub links: Vec<(String, PathBuf)>,
    /// 大きすぎて比べなかった、worktree の側のファイルの数
    pub skipped_large: usize,
}

/// `p` が `root` の中（`root` そのものを含む）か。
fn inside(p: &Path, root: &Path) -> bool {
    p.starts_with(root)
}

/// シンボリックリンクの先（相対ならリンクの置き場所から。実体があれば実体のパス）。
fn link_target(link: &Path) -> Option<PathBuf> {
    let t = std::fs::read_link(link).ok()?;
    let abs = if t.is_absolute() {
        t
    } else {
        link.parent().unwrap_or(Path::new("/")).join(t)
    };
    Some(std::fs::canonicalize(&abs).unwrap_or(abs))
}

/// worktree の変わったファイル（worktree からの相対パス）を、workspace と比べる。
pub(crate) fn check(
    worktree: &Path,
    changed: &[String],
    workspace: &Path,
    idx: &Index,
    lim: &Limits,
) -> Finding {
    let ws_real = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let mut f = Finding::default();
    for rel in changed {
        let p = worktree.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Some(t) = link_target(&p)
                && (inside(&t, &ws_real) || inside(&t, workspace))
            {
                f.links.push((rel.clone(), t));
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        if len > lim.max_file_bytes {
            f.skipped_large += 1;
            continue;
        }
        if len < lim.min_file_bytes {
            continue;
        }
        let Some(cands) = hash_file(&p).and_then(|h| idx.by_key.get(&(len, h))) else {
            continue;
        };
        if let Some(w) = cands.iter().find(|w| same_bytes(&p, w)) {
            f.copies.push((rel.clone(), w.clone()));
        }
    }
    f
}

/// 確かめの結果から、report_done を断る文（Err）か、添える注意（Ok。無ければ None）を作る。
pub(crate) fn verdict(idx: &Index, f: &Finding, lim: &Limits) -> Result<Option<String>, String> {
    if !f.copies.is_empty() || !f.links.is_empty() {
        let mut s = String::from(
            "workspace の中身が worktree に写っているので、完了を報告できません。worktree から消し（コミット済みなら履歴からも外し）、成果物は workspace の中に置いて artifact_add に workspace のパスで記録してください。判断に迷うときは ask で人間に相談してください。",
        );
        for (rel, w) in &f.copies {
            s.push_str(&format!(
                "\n- 中身が同じ: {rel} ＝ workspace の {}",
                w.display()
            ));
        }
        for (rel, t) in &f.links {
            s.push_str(&format!(
                "\n- workspace を指すシンボリックリンク: {rel} → {}",
                t.display()
            ));
        }
        return Err(s);
    }
    if idx.closed {
        return Ok(Some(
            "\n（workspace が閉じている（マウントしていない・空）ため、worktree の差分に workspace の中身が写っていないかを確かめられませんでした。シンボリックリンクだけを確かめました）".into(),
        ));
    }
    let mut notes = vec![];
    if idx.truncated {
        notes.push(format!(
            "workspace のファイルが {} 個を越えたので、残りは比べていません",
            lim.max_files
        ));
    }
    if idx.skipped_large > 0 || f.skipped_large > 0 {
        notes.push(format!(
            "{} MiB を越えるファイル（workspace の側 {} 個・worktree の側 {} 個）は比べていません",
            lim.max_file_bytes / (1024 * 1024),
            idx.skipped_large,
            f.skipped_large
        ));
    }
    Ok((!notes.is_empty()).then(|| {
        format!(
            "\n（workspace の中身が写っていないかの確かめ: {}）",
            notes.join("。")
        )
    }))
}

/// git を走らせ、標準出力を NUL で区切って返す（失敗なら None）。
fn git_z(dir: &Path, args: &[&str]) -> Option<Vec<String>> {
    let mut c = ccc2_stack::local_git(dir);
    c.args(args);
    let o = c.output().ok()?;
    o.status.success().then(|| {
        o.stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect()
    })
}

/// worktree の、基準のコミットからの追加・変更のファイル（コミット済みも未コミットも）と、まだ git に入れていない
/// ファイル（.gitignore で外したものを除く）。基準が無ければ HEAD から。git の外なら空。
pub(crate) fn changed_files(worktree: &Path, base: Option<&str>) -> Vec<String> {
    let base = base.filter(|b| !b.is_empty()).unwrap_or("HEAD");
    let mut v = git_z(
        worktree,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=AMT",
            base,
            "--",
        ],
    )
    .unwrap_or_default();
    for p in git_z(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )
    .unwrap_or_default()
    {
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// report_done の前の確かめ（git と、ファイルを読む）。Err なら断る。
pub(crate) fn guard(
    worktree: &Path,
    base: Option<&str>,
    workspace: &Path,
) -> Result<Option<String>, String> {
    let lim = Limits::default();
    let changed = changed_files(worktree, base);
    let idx = index_workspace(workspace, &lim);
    let f = check(worktree, &changed, workspace, &idx, &lim);
    verdict(&idx, &f, &lim)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "顧客の表（架空）: 1,2,3,4,5,6,7,8,9\n";

    fn lim() -> Limits {
        Limits::default()
    }

    #[test]
    fn finds_a_copied_file_and_names_the_pair() {
        let t = tempfile::tempdir().unwrap();
        let (ws, wt) = (t.path().join("ws"), t.path().join("wt"));
        std::fs::create_dir_all(ws.join("in")).unwrap();
        std::fs::create_dir_all(wt.join("src")).unwrap();
        std::fs::write(ws.join("in/data.csv"), BODY).unwrap();
        std::fs::write(wt.join("src/copy.csv"), BODY).unwrap();
        // 大きさとハッシュが同じでも、中身が違えば同じとしない（ここでは大きさだけ同じもの）
        std::fs::write(wt.join("src/other.txt"), BODY.replace('1', "0")).unwrap();
        let idx = index_workspace(&ws, &lim());
        assert!(!idx.closed);
        assert_eq!(idx.files, 1);
        let changed = vec!["src/copy.csv".to_string(), "src/other.txt".to_string()];
        let f = check(&wt, &changed, &ws, &idx, &lim());
        assert_eq!(
            f.copies,
            vec![("src/copy.csv".to_string(), ws.join("in/data.csv"))]
        );
        let err = verdict(&idx, &f, &lim()).unwrap_err();
        assert!(err.contains("src/copy.csv"));
        assert!(err.contains("in/data.csv"));
    }

    #[test]
    fn passes_when_nothing_matches_and_skips_tiny_files() {
        let t = tempfile::tempdir().unwrap();
        let (ws, wt) = (t.path().join("ws"), t.path().join("wt"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(ws.join("a.txt"), BODY).unwrap();
        std::fs::write(ws.join("empty"), "").unwrap();
        std::fs::write(wt.join("b.txt"), "別の中身です。これは workspace に無い\n").unwrap();
        std::fs::write(wt.join("empty"), "").unwrap();
        let idx = index_workspace(&ws, &lim());
        let changed = vec!["b.txt".to_string(), "empty".to_string(), "gone".to_string()];
        let f = check(&wt, &changed, &ws, &idx, &lim());
        assert_eq!(f, Finding::default());
        assert_eq!(verdict(&idx, &f, &lim()).unwrap(), None);
    }

    #[test]
    fn closed_workspace_is_reported_but_passes() {
        let t = tempfile::tempdir().unwrap();
        let (ws, wt) = (t.path().join("ws"), t.path().join("wt"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("x.txt"), BODY).unwrap();
        let idx = index_workspace(&ws, &lim());
        assert!(idx.closed);
        let f = check(&wt, &["x.txt".to_string()], &ws, &idx, &lim());
        let note = verdict(&idx, &f, &lim()).unwrap().unwrap();
        assert!(note.contains("閉じている"));
        // ディレクトリが無くても閉じているとみなす
        assert!(index_workspace(&t.path().join("none"), &lim()).closed);
    }

    #[test]
    fn rejects_a_symlink_into_the_workspace() {
        let t = tempfile::tempdir().unwrap();
        let (ws, wt) = (t.path().join("ws"), t.path().join("wt"));
        std::fs::create_dir_all(ws.join("d")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::os::unix::fs::symlink(ws.join("d"), wt.join("link")).unwrap();
        std::os::unix::fs::symlink("../ws", wt.join("rel")).unwrap();
        std::os::unix::fs::symlink(t.path(), wt.join("outside")).unwrap();
        // 閉じていても（空でも）リンクは断る
        let idx = index_workspace(&ws, &lim());
        let changed = vec!["link".to_string(), "rel".to_string(), "outside".to_string()];
        let f = check(&wt, &changed, &ws, &idx, &lim());
        let names: Vec<&str> = f.links.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(names, vec!["link", "rel"]);
        let err = verdict(&idx, &f, &lim()).unwrap_err();
        assert!(err.contains("シンボリックリンク"));
    }

    #[test]
    fn limits_skip_large_files_and_stop_at_the_count() {
        let t = tempfile::tempdir().unwrap();
        let (ws, wt) = (t.path().join("ws"), t.path().join("wt"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        let small = Limits {
            max_file_bytes: 64,
            max_files: 2,
            min_file_bytes: 1,
        };
        std::fs::write(ws.join("big"), "x".repeat(100)).unwrap();
        for i in 0..3 {
            std::fs::write(ws.join(format!("f{i}")), format!("中身 {i}")).unwrap();
        }
        std::fs::write(wt.join("big"), "x".repeat(100)).unwrap();
        let idx = index_workspace(&ws, &small);
        assert_eq!(idx.skipped_large, 1);
        assert!(idx.truncated);
        assert_eq!(idx.files, 2);
        let f = check(&wt, &["big".to_string()], &ws, &idx, &small);
        assert_eq!(f.skipped_large, 1);
        let note = verdict(&idx, &f, &small).unwrap().unwrap();
        assert!(note.contains("2 個を越えた"));
        assert!(note.contains("worktree の側 1 個"));
    }

    #[test]
    fn changed_files_cover_committed_uncommitted_and_untracked() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let run = |args: &[&str]| {
            let o = ccc2_stack::local_git(d).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.invalid"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(d.join("keep.txt"), "a").unwrap();
        std::fs::write(d.join("edit.txt"), "a").unwrap();
        std::fs::write(d.join("del.txt"), "a").unwrap();
        std::fs::write(d.join(".gitignore"), "ignored\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        let base = run(&["rev-parse", "HEAD"]);
        std::fs::write(d.join("committed.txt"), "b").unwrap();
        run(&["add", "committed.txt"]);
        run(&["commit", "-q", "-m", "next"]);
        std::fs::write(d.join("edit.txt"), "b").unwrap();
        std::fs::remove_file(d.join("del.txt")).unwrap();
        std::fs::write(d.join("new.txt"), "c").unwrap();
        std::fs::write(d.join("ignored"), "c").unwrap();
        let mut v = changed_files(d, Some(&base));
        v.sort();
        assert_eq!(v, vec!["committed.txt", "edit.txt", "new.txt"]);
    }
}
