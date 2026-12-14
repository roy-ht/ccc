//! ブランチの先頭のコミットを、checkout も worktree も作らずに git のオブジェクトから読む
//! （ブランチの画面の「Explorer」。読むだけ）。
//!
//! - 開いたときに `git ls-tree -r -t -l -z <commit>` で木を一度に読み、コミットを固定して持つ
//! - ファイルの中身は、木で分かった blob の id を `git cat-file blob <id>` で読む（パスを git に渡さない）
//! - パスは木の中の相対パスだけを受け付ける（`..`・絶対パス・空の部分は拒む）
//! - Project のディレクトリ・worktree の checkout・index は変えない（`--no-optional-locks` で読む）
//! - 画像だけは既存の画像の表示（パスで読む）を使うため、ccc2 のキャッシュに blob の id の名前で書き出す

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// 木の中の 1 つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: Kind,
    /// オブジェクトの id（submodule ならそのコミット）
    pub oid: String,
    /// blob の大きさ（バイト。tree・submodule は 0）
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// symlink（blob の中身がリンク先）
    Symlink,
    /// submodule（中身はこのリポジトリに無い）
    Submodule,
}

/// あるブランチの、ある時点のコミットの木。
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub repo: PathBuf,
    pub branch: String,
    pub commit: String,
    /// 根からの相対パス（`a/b.md`）→ 中身
    nodes: BTreeMap<String, Node>,
}

/// git を、ロックを取らない読むだけの形で動かす。
fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("git を動かせませんでした: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("git {} が失敗しました", args.first().unwrap_or(&""))
        } else {
            err
        });
    }
    Ok(out.stdout)
}

/// ブランチの今の先頭のコミット。git に無ければ Err。
pub fn resolve_branch(repo: &Path, branch: &str) -> Result<String, String> {
    if branch.is_empty() || branch.starts_with('-') || branch.contains("..") {
        return Err(format!("ブランチの名前として読めません: {branch}"));
    }
    let spec = format!("refs/heads/{branch}^{{commit}}");
    match git(repo, &["rev-parse", "--verify", "--quiet", &spec]) {
        Ok(out) => {
            let s = String::from_utf8_lossy(&out).trim().to_string();
            if s.is_empty() {
                Err(format!("ブランチ {branch} が git にありません"))
            } else {
                Ok(s)
            }
        }
        Err(_) => Err(format!("ブランチ {branch} が git にありません")),
    }
}

/// `git ls-tree -r -t -l -z` の出力を読む（`<mode> <type> <id> <size>\t<path>\0` の並び）。
pub fn parse_ls_tree(out: &[u8]) -> BTreeMap<String, Node> {
    let mut nodes = BTreeMap::new();
    for rec in out.split(|b| *b == 0) {
        let Some(tab) = rec.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let (head, path) = (&rec[..tab], &rec[tab + 1..]);
        let (Ok(head), Ok(path)) = (std::str::from_utf8(head), std::str::from_utf8(path)) else {
            continue;
        };
        if safe_rel(path).is_none() {
            continue;
        }
        let f: Vec<&str> = head.split_whitespace().collect();
        let [mode, typ, oid, size] = f[..] else {
            continue;
        };
        let kind = match (typ, mode) {
            ("tree", _) => Kind::Dir,
            ("commit", _) => Kind::Submodule,
            ("blob", "120000") => Kind::Symlink,
            ("blob", _) => Kind::File,
            _ => continue,
        };
        nodes.insert(
            path.to_string(),
            Node {
                kind,
                oid: oid.to_string(),
                size: size.parse().unwrap_or(0),
            },
        );
    }
    nodes
}

/// 木の中の相対パスとして受け付けられる形か（`..`・絶対パス・`.`・空の部分を拒む）。
/// 受け付けるなら、`/` でつないだ形を返す（根そのものは ""）。
pub fn safe_rel(rel: &str) -> Option<String> {
    if rel.is_empty() {
        return Some(String::new());
    }
    if rel.starts_with('/') || rel.contains('\0') {
        return None;
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return None;
    }
    Some(parts.join("/"))
}

/// 中身が Git LFS のポインタか。
pub fn is_lfs_pointer(bytes: &[u8]) -> bool {
    bytes.len() < 1024 && bytes.starts_with(b"version https://git-lfs.github.com/spec/v1")
}

impl Snapshot {
    /// ブランチの今の先頭を開く。
    pub fn open(repo: &Path, branch: &str) -> Result<Snapshot, String> {
        let commit = resolve_branch(repo, branch)?;
        Self::at(repo, branch, &commit)
    }

    /// 決まったコミットを開く。
    pub fn at(repo: &Path, branch: &str, commit: &str) -> Result<Snapshot, String> {
        if !commit.chars().all(|c| c.is_ascii_hexdigit()) || commit.is_empty() {
            return Err(format!("コミットの id として読めません: {commit}"));
        }
        let out = git(
            repo,
            &["ls-tree", "-r", "-t", "-l", "-z", "--full-tree", commit],
        )?;
        Ok(Snapshot {
            repo: repo.to_path_buf(),
            branch: branch.to_string(),
            commit: commit.to_string(),
            nodes: parse_ls_tree(&out),
        })
    }

    #[cfg(test)]
    pub fn from_nodes(nodes: BTreeMap<String, Node>) -> Snapshot {
        Snapshot {
            repo: PathBuf::from("/r"),
            branch: "b".into(),
            commit: "0123456789abcdef".into(),
            nodes,
        }
    }

    /// 短いコミットの id（7 文字）。
    pub fn short(&self) -> &str {
        &self.commit[..self.commit.len().min(7)]
    }

    /// Explorer の中のパス（根 + 相対パス）を、木の中の相対パスにする。根の外・`..` を含むものは None。
    pub fn rel_of(&self, root: &Path, p: &Path) -> Option<String> {
        let r = p.strip_prefix(root).ok()?;
        let mut parts = vec![];
        for c in r.components() {
            match c {
                Component::Normal(s) => parts.push(s.to_str()?.to_string()),
                _ => return None,
            }
        }
        safe_rel(&parts.join("/"))
    }

    /// 相対パスの中身（根は Dir）。
    pub fn node(&self, rel: &str) -> Option<Node> {
        let rel = safe_rel(rel)?;
        if rel.is_empty() {
            return Some(Node {
                kind: Kind::Dir,
                oid: String::new(),
                size: 0,
            });
        }
        self.nodes.get(&rel).cloned()
    }

    /// フォルダの中（名前と、フォルダか）。並びは名前の順。
    pub fn children(&self, dir: &str) -> Vec<(String, Kind)> {
        let Some(dir) = safe_rel(dir) else {
            return vec![];
        };
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        self.nodes
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter_map(|(k, n)| {
                let name = &k[prefix.len()..];
                (!name.contains('/')).then(|| (name.to_string(), n.kind))
            })
            .collect()
    }

    /// blob を読む（`max` バイトより大きければ読まない）。
    pub fn read(&self, n: &Node, max: u64) -> Result<Vec<u8>, String> {
        if !matches!(n.kind, Kind::File | Kind::Symlink) {
            return Err("ファイルではありません".into());
        }
        if n.size > max {
            return Err(format!("大きすぎるため読みません（{} KB）", n.size / 1024));
        }
        if !n.oid.chars().all(|c| c.is_ascii_hexdigit()) || n.oid.is_empty() {
            return Err("オブジェクトの id として読めません".into());
        }
        git(&self.repo, &["cat-file", "blob", &n.oid])
    }

    /// 画像を、既存の画像の表示が読めるよう `cache` の下に `<blob の id>.<拡張子>` で書き出す
    /// （同じ id のものがあればそれを使う。中身は id で決まるので書き換わらない）。
    pub fn image_file(
        &self,
        n: &Node,
        ext: &str,
        cache: &Path,
        max: u64,
    ) -> Result<PathBuf, String> {
        let ext: String = ext
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let path = cache.join(format!("{}.{ext}", n.oid));
        if path.is_file() {
            return Ok(path);
        }
        let bytes = self.read(n, max)?;
        if is_lfs_pointer(&bytes) {
            return Err("Git LFS のポインタです（実体は git のオブジェクトにありません）".into());
        }
        std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
        let tmp = cache.join(format!(".{}.{}.tmp", n.oid, std::process::id()));
        std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

/// 画像を書き出すキャッシュ（ccc2 のディレクトリの下。消してもよい）。
pub fn image_cache() -> PathBuf {
    crate::config::root().join("cache").join("explorer-blobs")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "commit.gpgsign=false", "-C"])
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn rejects_paths_outside_the_tree() {
        assert_eq!(safe_rel("docs/a.md").as_deref(), Some("docs/a.md"));
        assert_eq!(safe_rel("").as_deref(), Some(""));
        for bad in [
            "../x",
            "a/../../x",
            "a/..",
            "/etc/passwd",
            "./a",
            "a//b",
            "a/./b",
            "a/",
        ] {
            assert_eq!(safe_rel(bad), None, "{bad}");
        }
        let s = Snapshot::from_nodes(BTreeMap::new());
        let root = Path::new("/r");
        assert_eq!(
            s.rel_of(root, Path::new("/r/docs/a.md")).as_deref(),
            Some("docs/a.md")
        );
        assert_eq!(s.rel_of(root, Path::new("/r")).as_deref(), Some(""));
        assert_eq!(s.rel_of(root, Path::new("/etc/passwd")), None);
        assert_eq!(s.rel_of(root, Path::new("/r/../etc/passwd")), None);
        assert_eq!(s.rel_of(root, Path::new("/rx/a")), None);
        // ls-tree の出力に変なパスが混じっても木に入れない
        let n = parse_ls_tree(b"100644 blob abc 3\t../x\x00100644 blob abd 3\tok\x00");
        assert_eq!(n.keys().collect::<Vec<_>>(), vec!["ok"]);
        // 不正なブランチ名・コミットの id は git に渡さない
        assert!(resolve_branch(root, "-x").is_err());
        assert!(resolve_branch(root, "a..b").is_err());
        assert!(Snapshot::at(root, "b", "HEAD; rm").is_err());
    }

    #[test]
    fn parses_kinds_from_ls_tree() {
        let out = b"040000 tree t1       -\tdocs\0\
100644 blob b1      12\tdocs/a.md\0\
100755 blob b2       5\trun.sh\0\
120000 blob b3       4\tlink\0\
160000 commit c1     -\tvendor/sub\0";
        let n = parse_ls_tree(out);
        assert_eq!(n["docs"].kind, Kind::Dir);
        assert_eq!(n["docs/a.md"].kind, Kind::File);
        assert_eq!(n["docs/a.md"].size, 12);
        assert_eq!(n["run.sh"].kind, Kind::File);
        assert_eq!(n["link"].kind, Kind::Symlink);
        assert_eq!(n["vendor/sub"].kind, Kind::Submodule);
        assert_eq!(n["vendor/sub"].oid, "c1");
        let s = Snapshot::from_nodes(n);
        assert_eq!(
            s.children(""),
            vec![
                ("docs".to_string(), Kind::Dir),
                ("link".to_string(), Kind::Symlink),
                ("run.sh".to_string(), Kind::File)
            ]
        );
        assert_eq!(s.children("docs"), vec![("a.md".to_string(), Kind::File)]);
        assert!(s.children("../").is_empty());
        assert!(is_lfs_pointer(
            b"version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n"
        ));
        assert!(!is_lfs_pointer(b"# title"));
    }

    #[test]
    fn reads_branch_without_touching_the_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        std::fs::create_dir_all(repo.join("docs/img")).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "main\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "a"]);
        run(&repo, &["checkout", "-q", "-b", "feat/x"]);
        std::fs::write(repo.join("README.md"), "feat\n").unwrap();
        std::fs::write(repo.join("docs/img/a.png"), b"\x89PNG....").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "b"]);
        run(&repo, &["checkout", "-q", "main"]);
        // 手元を汚しておいても、読むのはコミットの中身
        std::fs::write(repo.join("README.md"), "dirty\n").unwrap();
        let before = run(&repo, &["status", "--porcelain"]);

        let s = Snapshot::open(&repo, "feat/x").unwrap();
        assert_eq!(s.commit, run(&repo, &["rev-parse", "feat/x"]));
        let n = s.node("README.md").unwrap();
        assert_eq!(s.read(&n, 1024).unwrap(), b"feat\n");
        assert!(s.read(&n, 2).is_err());
        assert_eq!(s.node("docs").unwrap().kind, Kind::Dir);
        assert_eq!(s.node("../README.md"), None);
        assert_eq!(s.node("nope"), None);
        let img = s.node("docs/img/a.png").unwrap();
        let cache = tmp.path().join("cache");
        let p = s.image_file(&img, "png", &cache, 1 << 20).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\x89PNG....");
        assert!(p.starts_with(&cache));

        // checkout・手元の変更は変わらない
        assert_eq!(run(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(run(&repo, &["status", "--porcelain"]), before);
        assert!(Snapshot::open(&repo, "nope").is_err());
    }
}
