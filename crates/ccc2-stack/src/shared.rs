//! アカウントをまたいで共有するフィーチャーブランチの印（specs/ccc2/feature-branches.md 12 章）。
//!
//! - 印は git の共通のディレクトリ（`git rev-parse --git-common-dir`）の下の `.ccc2/shared.json` に置く。
//!   git はこのファイルを知らないので、clone・fetch・push（`--mirror` を含む）のどれでも外へ運ばれない。
//!   worktree からも同じ場所が見える
//! - 読み書きと、当て先のブランチを動かす操作（マージ・載せ替え・マージの確定）は、同じ場所の
//!   `.ccc2/lock` の flock の中で行う（プロセスが落ちれば OS が外す。印は一時ファイルから付け替えるので、印のファイル自体にはかけない）
//! - 印に入れるのは、ブランチの名前・親・分岐の時点・状態・PR の番号・default ブランチの名前と、
//!   作った Board・載せ替えの衝突を直している Board の ID だけ（Epic の中身・会話は入れない）

use crate::{GitError, Repo, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// 印とロックを置くディレクトリ（git の共通のディレクトリの下）。
pub const SHARED_DIR: &str = ".ccc2";
/// 印のファイルの名前（ブランチ以外の共有の印もこの 1 つのファイルの別のキーに入れる）。
pub const SHARED_FILE: &str = "shared.json";
/// ロックのファイルの名前。
pub const LOCK_FILE: &str = "lock";
/// 印の形式の番号。
pub const VERSION: u32 = 1;

/// 印のファイル全体。ブランチ以外の印が増えたら、別のキーとして足す（知らないキーは読み書きで残す）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub branches: SharedBranches,
    /// 知らないキー（新しい ccc2 が足したもの）。書き戻すときにそのまま残す
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// フィーチャーブランチの木。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedBranches {
    /// default ブランチ（幹）の名前。git にあるものだけを書く
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// フィーチャーブランチ（名前 → 印）。名前は今の名前（削除したものは `canceled/…`）
    #[serde(default)]
    pub items: BTreeMap<String, SharedBranch>,
}

/// 1 つのフィーチャーブランチの印。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedBranch {
    /// 分岐元の名前（default ブランチかほかのフィーチャーブランチ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// 分岐の時点のコミット
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<String>,
    /// `open` / `in_review` / `merged` / `abandoned`
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i64>,
    /// 削除したときの元の名前
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canceled_from: Option<String>,
    /// 載せ替えの衝突を直している Board の ID（ほかの Board は、その間このブランチを載せ替えない・マージしない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restack_by: Option<String>,
    /// 印を作った Board の ID
    #[serde(default)]
    pub by: String,
    /// 最後に変えた時刻（ミリ秒）
    #[serde(default)]
    pub updated_at: i64,
}

impl Repo {
    /// git の共通のディレクトリ（worktree から見ても本体の `.git`）。
    pub fn common_dir(&self) -> Result<PathBuf> {
        let out = self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        Ok(PathBuf::from(out.trim()))
    }

    /// `a` が `b` の祖先か（同じコミットも祖先とみなす）。
    pub fn is_ancestor(&self, a: &str, b: &str) -> Result<bool> {
        let out = self.run(&["merge-base", "--is-ancestor", a, b], &[])?;
        match out.code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(GitError(format!(
                "git merge-base --is-ancestor: {}",
                out.stderr.trim()
            ))),
        }
    }

    /// 印とロックを置くディレクトリ（無ければ作る）。
    pub fn shared_dir(&self) -> Result<PathBuf> {
        let d = self.common_dir()?.join(SHARED_DIR);
        std::fs::create_dir_all(&d)
            .map_err(|e| GitError(format!("{} を作れません: {e}", d.display())))?;
        Ok(d)
    }

    /// 印のファイルの場所。
    pub fn shared_path(&self) -> Result<PathBuf> {
        Ok(self.common_dir()?.join(SHARED_DIR).join(SHARED_FILE))
    }

    /// 印を読む（無ければ空）。
    pub fn read_shared(&self) -> Result<SharedFile> {
        read_shared_at(&self.shared_path()?)
    }

    /// 印を書く（一時ファイルに書いてから付け替える。途中で落ちても半端なファイルを残さない）。
    /// ロックの中で呼ぶ。
    pub fn write_shared(&self, f: &SharedFile) -> Result<()> {
        write_shared_at(&self.shared_dir()?.join(SHARED_FILE), f)
    }

    /// リポジトリ共通のロックを取る（`wait` まで待つ。取れなければ Err）。
    /// 同じスレッドの中で重ねて取ってもよい（外側のロックをそのまま使う）。
    pub fn lock(&self, wait: Duration) -> Result<RepoLock> {
        RepoLock::acquire(&self.shared_dir()?.join(LOCK_FILE), wait)
    }
}

pub fn read_shared_at(path: &Path) -> Result<SharedFile> {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Ok(SharedFile::default()),
        Ok(s) => serde_json::from_str(&s).map_err(|e| {
            GitError(format!(
                "共有の印 {} を読めません（{e}）。壊れていれば、人間に直すか消してもらってください",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SharedFile::default()),
        Err(e) => Err(GitError(format!("{} を読めません: {e}", path.display()))),
    }
}

pub fn write_shared_at(path: &Path, f: &SharedFile) -> Result<()> {
    let mut f = f.clone();
    f.version = VERSION;
    let text = serde_json::to_string_pretty(&f)
        .map_err(|e| GitError(format!("共有の印を書けません: {e}")))?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, text + "\n")
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            GitError(format!("{} を書けません: {e}", path.display()))
        })
}

/// 同じプロセスの中で、どのスレッドがどのロックを何重に持っているか。
static HELD: Mutex<Option<HashMap<PathBuf, (ThreadId, usize)>>> = Mutex::new(None);

/// リポジトリ共通のロック（落とすと外れる）。
#[derive(Debug)]
pub struct RepoLock {
    path: PathBuf,
    /// 外側のロックのときだけ持つ（閉じると flock が外れる）
    _file: Option<File>,
}

impl RepoLock {
    fn acquire(path: &Path, wait: Duration) -> Result<RepoLock> {
        let me = std::thread::current().id();
        {
            let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
            let map = g.get_or_insert_with(HashMap::new);
            if let Some((tid, depth)) = map.get_mut(path)
                && *tid == me
            {
                *depth += 1;
                return Ok(RepoLock {
                    path: path.to_path_buf(),
                    _file: None,
                });
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(|e| GitError(format!("ロック {} を開けません: {e}", path.display())))?;
        let start = Instant::now();
        loop {
            use std::os::fd::AsRawFd;
            // SAFETY: 開いているファイルの fd に対する flock。LOCK_NB なので待たない
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                break;
            }
            if start.elapsed() >= wait {
                return Err(GitError(format!(
                    "リポジトリのロック {} を取れません（ほかのアカウントの ccc2 がブランチを操作しています）。少し後でやり直します",
                    path.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new)
            .insert(path.to_path_buf(), (me, 1));
        Ok(RepoLock {
            path: path.to_path_buf(),
            _file: Some(file),
        })
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_mut()
            && let Some((_, depth)) = map.get_mut(&self.path)
        {
            if *depth > 1 {
                *depth -= 1;
            } else {
                map.remove(&self.path);
            }
        }
        // _file を閉じると flock が外れる
    }
}

/// ロックを待つ長さの既定。
pub const LOCK_WAIT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (tempfile::TempDir, Repo) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap().join("r");
        std::fs::create_dir_all(&root).unwrap();
        let st = std::process::Command::new("git")
            .current_dir(&root)
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap();
        assert!(st.success());
        (t, Repo { root })
    }

    /// ロックは同じスレッドでは重ねて取れ、ほかのスレッド（ほかのアカウントの ccc2 と同じ扱い）は待たされる。
    /// 印は .git/.ccc2/ の下に置き、知らないキーは書き戻しで残す
    #[test]
    fn lock_and_shared_file() {
        let (_t, r) = repo();
        let outer = r.lock(LOCK_WAIT).unwrap();
        let inner = r.lock(LOCK_WAIT).unwrap();
        let r2 = r.clone();
        let other = std::thread::spawn(move || r2.lock(Duration::from_millis(200)).is_err())
            .join()
            .unwrap();
        assert!(other, "ほかのスレッドは取れない");
        drop(inner);
        let r2 = r.clone();
        assert!(
            std::thread::spawn(move || r2.lock(Duration::from_millis(200)).is_err())
                .join()
                .unwrap(),
            "外側を持っている間は取れない"
        );
        drop(outer);
        let r2 = r.clone();
        assert!(
            std::thread::spawn(move || r2.lock(Duration::from_millis(200)).is_ok())
                .join()
                .unwrap()
        );
        assert!(r.root.join(".git/.ccc2/lock").is_file());

        assert_eq!(r.read_shared().unwrap(), SharedFile::default());
        std::fs::write(
            r.root.join(".git/.ccc2/shared.json"),
            r#"{"version":1,"future":{"x":1},"branches":{"default":"main","items":{}}}"#,
        )
        .unwrap();
        let mut f = r.read_shared().unwrap();
        assert_eq!(f.branches.default.as_deref(), Some("main"));
        f.branches.items.insert(
            "feat/x".into(),
            SharedBranch {
                state: "open".into(),
                by: "aaaaaa".into(),
                ..Default::default()
            },
        );
        r.write_shared(&f).unwrap();
        let text = std::fs::read_to_string(r.root.join(".git/.ccc2/shared.json")).unwrap();
        assert!(text.contains("\"future\""), "{text}");
        assert_eq!(r.read_shared().unwrap(), f);
    }
}
