//! 変更スタック（specs/ccc2/change-stack.md）を git の標準機能だけで扱う。
//!
//! - タスクの作業場所は `git worktree` で作り、ブランチは `ccc/<board-id>/task-<id>`
//! - 統合ツリーと PR 用ブランチは、作業ディレクトリを使わずに
//!   `git merge-tree --write-tree` と `git commit-tree` だけで作る（ユーザーの作業を汚さない）
//! - 統合ツリーは `refs/ccc/<board-id>/integration` に置く（`integration_ref`）

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// 統合ツリーの参照名（Task Board ごと）。
pub fn integration_ref(board_id: &str) -> String {
    format!("refs/ccc/{board_id}/integration")
}
pub const TRAILER: &str = "Ccc-Change";

/// git の設定に名前・メールが無いときに、ccc2 がするコミットに使う名前とメール。
pub const FALLBACK_NAME: &str = "ccc2";
pub const FALLBACK_EMAIL: &str = "ccc2@localhost";

#[derive(Debug, Clone)]
pub struct GitError(pub String);

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

pub type Result<T> = std::result::Result<T, GitError>;

/// 1 つのリポジトリに対する git 操作。
#[derive(Debug, Clone)]
pub struct Repo {
    pub root: PathBuf,
}

/// git を実行した結果（終了コードを含む）。
struct Out {
    ok: bool,
    code: i32,
    stdout: String,
    stderr: String,
}

impl Repo {
    /// `dir` を含むリポジトリ（worktree の場合はその worktree の最上位）。
    pub fn discover(dir: &Path) -> Result<Repo> {
        let out = raw(dir, &["rev-parse", "--show-toplevel"], &[])?;
        if !out.ok {
            return Err(GitError(format!(
                "{} は git リポジトリではありません",
                dir.display()
            )));
        }
        Ok(Repo {
            root: PathBuf::from(out.stdout.trim()),
        })
    }

    /// worktree から見ても同じになる、本体リポジトリの場所。
    pub fn main_root(&self) -> Result<PathBuf> {
        let common = self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let p = PathBuf::from(common.trim());
        Ok(if p.file_name().is_some_and(|n| n == ".git") {
            p.parent().unwrap().to_path_buf()
        } else {
            p
        })
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Out> {
        raw(&self.root, args, env)
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let out = self.run(args, &[])?;
        if !out.ok {
            return Err(GitError(format!(
                "git {}: {}",
                args.join(" "),
                out.stderr.trim()
            )));
        }
        Ok(out.stdout)
    }

    /// ccc2 がするコミット（commit・commit-tree）の名前とメールを決める。
    ///
    /// git の設定（このリポジトリから見える `user.name` / `user.email`）があればそれを使う
    /// （何も足さず、git に任せる）。無いものだけ `ccc2` / `ccc2@localhost` にする環境変数を返す。
    /// 名前とメールは別々に判定する。`committer_only` なら作者は足さない（作者を引き継ぐとき）。
    fn fallback_identity(&self, committer_only: bool) -> Result<Vec<(&'static str, &'static str)>> {
        let has = |key: &str| -> Result<bool> {
            let out = self.run(&["config", "--get", key], &[])?;
            Ok(out.ok && !out.stdout.trim().is_empty())
        };
        let mut env = vec![];
        if !has("user.name")? {
            env.push(("GIT_COMMITTER_NAME", FALLBACK_NAME));
            if !committer_only {
                env.push(("GIT_AUTHOR_NAME", FALLBACK_NAME));
            }
        }
        if !has("user.email")? {
            env.push(("GIT_COMMITTER_EMAIL", FALLBACK_EMAIL));
            if !committer_only {
                env.push(("GIT_AUTHOR_EMAIL", FALLBACK_EMAIL));
            }
        }
        Ok(env)
    }

    pub fn rev(&self, rev: &str) -> Result<String> {
        Ok(self
            .git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")])?
            .trim()
            .to_string())
    }

    pub fn try_rev(&self, rev: &str) -> Option<String> {
        self.rev(rev).ok()
    }

    pub fn current_branch(&self) -> Option<String> {
        self.git(&["symbolic-ref", "--short", "-q", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn is_dirty(&self) -> Result<bool> {
        Ok(!self.git(&["status", "--porcelain"])?.trim().is_empty())
    }

    // ---- タスクの作業場所 ------------------------------------------------

    /// タスク用の worktree を作る。既にあればそれを返す。
    pub fn create_worktree(&self, path: &Path, branch: &str, base: &str) -> Result<Worktree> {
        let base_rev = self.rev(base)?;
        if path.join(".git").exists() {
            return Ok(Worktree {
                path: path.to_path_buf(),
                branch: branch.to_string(),
                base_rev,
            });
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| GitError(e.to_string()))?;
        }
        let p = path.display().to_string();
        let exists = self.try_rev(&format!("refs/heads/{branch}")).is_some();
        if exists {
            self.git(&["worktree", "add", &p, branch])?;
        } else {
            self.git(&["worktree", "add", "-b", branch, &p, &base_rev])?;
        }
        Ok(Worktree {
            path: path.to_path_buf(),
            branch: branch.to_string(),
            base_rev,
        })
    }

    pub fn remove_worktree(&self, path: &Path) -> Result<()> {
        self.git(&["worktree", "remove", "--force", &path.display().to_string()])
            .map(|_| ())
    }

    /// worktree に未コミットの変更があれば、タスクの成果としてコミットする。
    /// `exclude` のパス（リポジトリの根からの相対パス。共有のためのリンクなど）は含めない。
    /// コミットしたら true。
    pub fn commit_all(&self, message: &str, exclude: &[String]) -> Result<bool> {
        // ignore されているものは、もともと入らない（指定すると git add がエラーにする）
        let exclude: Vec<String> = exclude
            .iter()
            .filter(|e| {
                !self
                    .run(&["check-ignore", "-q", e.as_str()], &[])
                    .is_ok_and(|o| o.ok)
            })
            .cloned()
            .collect();
        let spec = pathspec(&exclude);
        let mut status = vec!["status", "--porcelain", "--"];
        status.extend(spec.iter().map(String::as_str));
        if self.git(&status)?.trim().is_empty() {
            return Ok(false);
        }
        let mut add = vec!["add", "-A", "--"];
        add.extend(spec.iter().map(String::as_str));
        self.git(&add)?;
        if self.git(&["diff", "--cached", "--quiet"]).is_ok() {
            return Ok(false);
        }
        // 作者・コミッターは git の設定の名前（無い分だけ ccc2 にする）。署名（commit.gpgsign）などの設定はそのまま効く
        let env = self.fallback_identity(false)?;
        let out = self.run(&["commit", "-q", "-m", message], &env)?;
        if !out.ok {
            return Err(GitError(format!("commit: {}", out.stderr.trim())));
        }
        Ok(true)
    }

    /// コミットされていないファイル（git で管理していないもの・.gitignore されたもの）。
    /// `exclude` のパスは除く。タスクが worktree に取り残した生成物を見つけるのに使う。
    pub fn stray_files(&self, exclude: &[String]) -> Result<Vec<String>> {
        let spec = pathspec(exclude);
        let mut args = vec![
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=normal",
            "--",
        ];
        args.extend(spec.iter().map(String::as_str));
        Ok(self
            .git(&args)?
            .lines()
            .filter_map(|l| l.strip_prefix("?? ").or_else(|| l.strip_prefix("!! ")))
            .map(|p| p.trim_matches('"').to_string())
            .collect())
    }

    /// `rev` を合わせる途中まで進める（コミットはしない）。衝突したファイルを返す。
    /// 競合の解消のタスクで、Task Agent が衝突を直してコミットできるようにする。
    pub fn start_merge(&self, rev: &str) -> Result<Vec<String>> {
        let out = self.run(&["merge", "--no-ff", "--no-commit", rev], &[])?;
        let conflicts: Vec<String> = self
            .git(&["diff", "--name-only", "--diff-filter=U"])?
            .lines()
            .map(str::to_string)
            .collect();
        if !out.ok && conflicts.is_empty() {
            return Err(GitError(format!("merge: {}", out.stderr.trim())));
        }
        Ok(conflicts)
    }

    /// `base..head` のコミット（古い順）。
    pub fn commits(&self, base: &str, head: &str) -> Result<Vec<Commit>> {
        let out = self.git(&[
            "log",
            "--reverse",
            "--format=%H%x1f%s",
            &format!("{base}..{head}"),
        ])?;
        Ok(out
            .lines()
            .filter_map(|l| l.split_once('\x1f'))
            .map(|(h, s)| Commit {
                rev: h.to_string(),
                subject: s.to_string(),
            })
            .collect())
    }

    pub fn diff_stat(&self, base: &str, head: &str) -> Result<String> {
        self.git(&["diff", "--stat", &format!("{base}...{head}")])
    }

    pub fn diff(&self, base: &str, head: &str) -> Result<String> {
        self.git(&["diff", &format!("{base}...{head}")])
    }

    // ---- 合わせる（作業ディレクトリを使わない） --------------------------

    /// `ours` に、`merge_base` からの `theirs` の変更を合わせた tree。
    pub fn merge_tree(&self, merge_base: &str, ours: &str, theirs: &str) -> Result<Merged> {
        let out = self.run(
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "--merge-base",
                merge_base,
                ours,
                theirs,
            ],
            &[],
        )?;
        let mut lines = out.stdout.lines();
        let tree = lines.next().unwrap_or("").trim().to_string();
        match out.code {
            0 => Ok(Merged::Clean(tree)),
            1 => Ok(Merged::Conflict(
                lines
                    .map(str::to_string)
                    .filter(|l| !l.is_empty())
                    .collect(),
            )),
            _ => Err(GitError(format!("merge-tree: {}", out.stderr.trim()))),
        }
    }

    fn commit_tree(
        &self,
        tree: &str,
        parents: &[&str],
        message: &str,
        author: Option<&Author>,
    ) -> Result<String> {
        let mut args = vec!["commit-tree", tree];
        for p in parents {
            args.push("-p");
            args.push(p);
        }
        args.push("-m");
        args.push(message);
        let mut env: Vec<(&str, &str)> = vec![];
        if let Some(a) = author {
            env.extend([
                ("GIT_AUTHOR_NAME", a.name.as_str()),
                ("GIT_AUTHOR_EMAIL", a.email.as_str()),
                ("GIT_AUTHOR_DATE", a.date.as_str()),
            ]);
        }
        // 作者を引き継ぐときはコミッターだけ、git の設定に無い分を ccc2 にする
        env.extend(self.fallback_identity(author.is_some())?);
        let out = self.run(&args, &env)?;
        if !out.ok {
            return Err(GitError(format!("commit-tree: {}", out.stderr.trim())));
        }
        Ok(out.stdout.trim().to_string())
    }

    fn tree_of(&self, rev: &str) -> Result<String> {
        Ok(self
            .git(&["rev-parse", &format!("{rev}^{{tree}}")])?
            .trim()
            .to_string())
    }

    fn author_of(&self, rev: &str) -> Result<(Author, String)> {
        let out = self.git(&["log", "-1", "--format=%an%x1f%ae%x1f%aI%x1f%B", rev])?;
        let mut p = out.splitn(4, '\x1f');
        let a = Author {
            name: p.next().unwrap_or("").to_string(),
            email: p.next().unwrap_or("").to_string(),
            date: p.next().unwrap_or("").to_string(),
        };
        Ok((a, p.next().unwrap_or("").trim_end().to_string()))
    }

    pub fn update_ref(&self, name: &str, rev: &str) -> Result<()> {
        self.git(&["update-ref", name, rev]).map(|_| ())
    }

    /// Stack の Change を順に `base` に合わせ、統合ツリーを作る。
    /// 合わせられない Change は飛ばして、衝突したファイルを返す。
    pub fn build_integration(
        &self,
        base: &str,
        changes: &[StackItem],
        ref_name: &str,
    ) -> Result<Integration> {
        let base_rev = self.rev(base)?;
        let mut acc = base_rev.clone();
        let mut results = Vec::new();
        for c in changes {
            let head = match self.try_rev(&c.head_rev) {
                Some(h) => h,
                None => {
                    results.push((c.id, Err(vec![format!("{} が見つかりません", c.head_rev)])));
                    continue;
                }
            };
            let mb = self
                .try_rev(&c.base_rev)
                .unwrap_or_else(|| base_rev.clone());
            match self.merge_tree(&mb, &acc, &head)? {
                Merged::Clean(tree) => {
                    acc = self.commit_tree(
                        &tree,
                        &[&acc, &head],
                        &format!("ccc2 統合: {}", c.title),
                        None,
                    )?;
                    results.push((c.id, Ok(())));
                }
                Merged::Conflict(files) => results.push((c.id, Err(files))),
            }
        }
        self.update_ref(ref_name, &acc)?;
        Ok(Integration {
            base_rev,
            head: acc,
            results,
        })
    }

    /// 選んだ Change を `base` の上に 1 コミットずつ積み直し、PR 用のブランチを作る。
    /// 各コミットには `Ccc-Change` trailer を付ける。
    pub fn build_bundle_branch(
        &self,
        base: &str,
        branch: &str,
        changes: &[StackItem],
    ) -> Result<String> {
        let acc = match self.replay(&self.rev(base)?, changes)? {
            Ok(acc) => acc,
            Err(c) => return Err(GitError(c.to_string())),
        };
        self.update_ref(&format!("refs/heads/{branch}"), &acc)?;
        Ok(acc)
    }

    /// 選んだ Change を `base_rev` の上に積み直す（trailer 付き）。
    /// 積めたら先頭の commit、衝突したらその場所を返す（どちらも参照は動かさない）。
    ///
    /// - Change の commit は first-parent をたどって 1 つずつ積む。競合の解消の Epic のブランチは
    ///   「統合ツリーの上で元の Change を合わせたマージの commit」なので、マージの commit の
    ///   第 1 親からの差分（元の変更＋解消）だけを積み、第 2 親側の元の commit は積まない
    /// - 1 つずつでは積めないとき（途中の commit が衝突するなど）は、Change 全体を 1 つの commit にまとめて
    ///   3-way merge で積む（統合ツリーと同じ判定）。それでも衝突したら、衝突として返す
    fn replay(
        &self,
        base_rev: &str,
        changes: &[StackItem],
    ) -> Result<std::result::Result<String, ReplayConflict>> {
        let mut acc = base_rev.to_string();
        for c in changes {
            match self.replay_one(&acc, c)? {
                Ok(next) => acc = next,
                Err(conflict) => return Ok(Err(conflict)),
            }
        }
        Ok(Ok(acc))
    }

    /// 1 つの Change を `onto` の上に積む（`replay` を参照）。
    fn replay_one(
        &self,
        onto: &str,
        c: &StackItem,
    ) -> Result<std::result::Result<String, ReplayConflict>> {
        let head = self.rev(&c.head_rev)?;
        let mb = self.rev(&c.base_rev)?;
        let mut acc = onto.to_string();
        let mut stepwise = true;
        for commit in self.first_parent_commits(&mb, &head)? {
            let parent = self.rev(&format!("{}^", commit.rev))?;
            let tree = match self.merge_tree(&parent, &acc, &commit.rev)? {
                Merged::Clean(t) => t,
                Merged::Conflict(_) => {
                    stepwise = false;
                    break;
                }
            };
            if tree == self.tree_of(&acc)? {
                continue; // 既に入っている変更
            }
            let (author, body) = self.author_of(&commit.rev)?;
            let msg = with_trailer(&body, &c.change_id);
            acc = self.commit_tree(&tree, &[&acc], &msg, Some(&author))?;
        }
        if stepwise {
            return Ok(Ok(acc));
        }
        // Change 全体を 1 つにまとめて積む
        match self.merge_tree(&mb, onto, &head)? {
            Merged::Clean(tree) => {
                if tree == self.tree_of(onto)? {
                    return Ok(Ok(onto.to_string()));
                }
                let (author, _) = self.author_of(&head)?;
                let msg = with_trailer(&c.title, &c.change_id);
                Ok(Ok(self.commit_tree(&tree, &[onto], &msg, Some(&author))?))
            }
            Merged::Conflict(files) => Ok(Err(ReplayConflict {
                change: c.id,
                title: c.title.clone(),
                commit: head[..8].to_string(),
                files,
            })),
        }
    }

    /// `changes` を `base` の先頭の上に積み直したときに衝突するか（参照は動かさない）。
    /// 衝突しなければ None。統合ツリーで衝突が解けたように見えるときに、マージで衝突した Change の印を
    /// 消してよいかを確かめるのに使う。
    pub fn replay_conflict(
        &self,
        base: &str,
        changes: &[StackItem],
    ) -> Result<Option<ReplayConflict>> {
        Ok(self.replay(&self.rev(base)?, changes)?.err())
    }

    /// `base..head` の first-parent の commit（古い順）。
    pub fn first_parent_commits(&self, base: &str, head: &str) -> Result<Vec<Commit>> {
        let out = self.git(&[
            "log",
            "--reverse",
            "--first-parent",
            "--format=%H%x1f%s",
            &format!("{base}..{head}"),
        ])?;
        Ok(out
            .lines()
            .filter_map(|l| l.split_once('\x1f'))
            .map(|(h, s)| Commit {
                rev: h.to_string(),
                subject: s.to_string(),
            })
            .collect())
    }

    /// 選んだ Change を、ブランチ `branch`（worktree の分岐元のブランチ）へ直接マージする。
    ///
    /// - Change を `branch` の先頭の上に積み直し（PR 用ブランチと同じ commit）、それを合わせるマージの commit を作る
    /// - 衝突したら何も変えずに `MergeOutcome::Conflict` を返す
    /// - `branch` がどこかの worktree で開かれていれば、その作業ディレクトリに未コミットの変更が無いときだけ
    ///   `git merge --ff-only` で進める（変更があれば何も変えずに `Dirty`。進めると上書きされる管理していないファイルも含む）。
    ///   開かれていなければ参照だけを進める
    pub fn merge_into_branch(
        &self,
        branch: &str,
        changes: &[StackItem],
        message: &str,
    ) -> Result<MergeOutcome> {
        let full = format!("refs/heads/{branch}");
        let base_rev = self
            .try_rev(&full)
            .ok_or_else(|| GitError(format!("ブランチ {branch} がありません")))?;
        let acc = match self.replay(&base_rev, changes)? {
            Ok(acc) => acc,
            Err(c) => return Ok(MergeOutcome::Conflict(c)),
        };
        if acc == base_rev {
            return Ok(MergeOutcome::AlreadyMerged);
        }
        let tree = self.tree_of(&acc)?;
        let merge = self.commit_tree(&tree, &[&base_rev, &acc], message, None)?;
        match self.worktree_of(&full)? {
            Some(dir) => {
                let wt = Repo { root: dir.clone() };
                let dirty = wt.blocking_changes(&base_rev, &merge)?;
                if !dirty.is_empty() {
                    return Ok(MergeOutcome::Dirty(dir, dirty));
                }
                let out = wt.run(&["merge", "--ff-only", "-q", &merge], &[])?;
                if !out.ok {
                    return Err(GitError(format!(
                        "{} で {branch} を進められません: {}",
                        dir.display(),
                        out.stderr.trim()
                    )));
                }
            }
            None => {
                // 途中でほかの誰かが進めていたら失敗させる（古い値を確かめて書き換える）
                self.git(&["update-ref", &full, &merge, &base_rev])?;
            }
        }
        Ok(MergeOutcome::Merged(merge))
    }

    /// この作業ディレクトリを `from` から `to` へ進める妨げになる、コミットされていない変更（パスの一覧）。
    /// - 管理しているファイルの未コミットの変更（どのファイルでも。人間の作業を壊さないため）
    /// - `from..to` で変わるファイルと同じ場所にある、管理していないファイル・ignore されたファイル
    ///   （進めると上書きされるか、git が進めるのを拒むもの）
    fn blocking_changes(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let mut out: Vec<String> = self
            .git(&["status", "--porcelain", "--untracked-files=no"])?
            .lines()
            .filter_map(|l| l.get(3..))
            .map(|p| p.trim_matches('"').to_string())
            .collect();
        let touched: Vec<String> = self
            .git(&["diff", "--name-only", "--no-renames", from, to])?
            .lines()
            .map(str::to_string)
            .collect();
        if !touched.is_empty() {
            let mut args = vec![
                "status",
                "--porcelain",
                "--ignored=matching",
                "--untracked-files=all",
                "--",
            ];
            args.extend(touched.iter().map(String::as_str));
            for l in self.git(&args)?.lines() {
                if let Some(p) = l.strip_prefix("?? ").or_else(|| l.strip_prefix("!! ")) {
                    let p = p.trim_matches('"').to_string();
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
        Ok(out)
    }

    /// ブランチ（`refs/heads/...`）を開いている worktree の場所。
    pub fn worktree_of(&self, full_ref: &str) -> Result<Option<PathBuf>> {
        let out = self.git(&["worktree", "list", "--porcelain"])?;
        let mut path: Option<PathBuf> = None;
        for line in out.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(p));
            } else if line.strip_prefix("branch ") == Some(full_ref) {
                return Ok(path);
            }
        }
        Ok(None)
    }

    /// Change の内容がすでに `base` に入っているか（squash merge でも判定できる）。
    pub fn is_merged_into(&self, base: &str, change: &StackItem) -> Result<bool> {
        let base_rev = self.rev(base)?;
        let Some(head) = self.try_rev(&change.head_rev) else {
            return Ok(false);
        };
        // trailer で探す
        let grep = self.git(&[
            "log",
            "--format=%H",
            &format!("--grep={TRAILER}: {}", change.change_id),
            &base_rev,
        ])?;
        if !grep.trim().is_empty() {
            return Ok(true);
        }
        let mb = self
            .try_rev(&change.base_rev)
            .unwrap_or_else(|| base_rev.clone());
        if self.commits(&mb, &head)?.is_empty() {
            return Ok(false); // 中身の無い Change
        }
        // 合わせても base が変わらない = 中身はもう入っている
        match self.merge_tree(&mb, &base_rev, &head)? {
            Merged::Clean(tree) => Ok(tree == self.tree_of(&base_rev)?),
            Merged::Conflict(_) => Ok(false),
        }
    }
}

fn with_trailer(body: &str, change_id: &str) -> String {
    let line = format!("{TRAILER}: {change_id}");
    if body.contains(&line) {
        return body.to_string();
    }
    let sep = if body.lines().last().is_some_and(|l| l.contains(": ")) {
        "\n"
    } else {
        "\n\n"
    };
    format!("{body}{sep}{line}\n")
}

/// ccc2 が走らせる git の PATH（None ならプロセスの PATH のまま）。
static COMMAND_PATH: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// ccc2 が走らせる git の PATH を決める（設定で PATH に足すディレクトリを変えたとき、起動し直さずに効かせるため）。
pub fn set_command_path(path: Option<String>) {
    *COMMAND_PATH.write().unwrap_or_else(|e| e.into_inner()) = path;
}

fn command_path() -> Option<String> {
    COMMAND_PATH
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// ローカルだけで済む git の操作に使うコマンド（`git` の後ろに引数を足して使う）。
///
/// ccc2 が自分で走らせる git は、worktree・merge-tree・commit-tree・status などリポジトリの中で完結する
/// 操作だけで、資格情報は要らない。そこで資格情報のヘルパー（osxkeychain など）を呼ばないようにする。
/// - `-c credential.helper=`: 設定ファイルのヘルパーの一覧を空にする（キーチェーンに触れない）
/// - `GIT_TERMINAL_PROMPT=0`: 端末で資格情報を尋ねない
///
/// エージェントが端末で動かす git（push など）には関わらない（その git はユーザーの設定どおりに動く）。
pub fn local_git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    if let Some(p) = command_path() {
        // git を探す場所も、git が呼ぶコマンド（フックなど）の PATH もこれにする
        c.env("PATH", p);
    }
    c.current_dir(dir)
        .args(["-c", "credential.helper="])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    c
}

fn raw(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Out> {
    let out = local_git(dir)
        .args(args)
        .envs(env.iter().copied())
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| GitError(format!("git を実行できません: {e}")))?;
    Ok(Out {
        ok: out.status.success(),
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[derive(Debug, Clone)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base_rev: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub rev: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Merged {
    Clean(String),
    Conflict(Vec<String>),
}

struct Author {
    name: String,
    email: String,
    date: String,
}

/// 積み直しで衝突した場所。
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayConflict {
    /// StackItem の id
    pub change: i64,
    pub title: String,
    /// 積み直せなかった commit（短い形）
    pub commit: String,
    pub files: Vec<String>,
}

impl std::fmt::Display for ReplayConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "「{}」の {} を積み直せません（衝突: {}）",
            self.title,
            self.commit,
            self.files.join(", ")
        )
    }
}

/// 分岐元のブランチへのマージの結果。
#[derive(Debug, Clone, PartialEq)]
pub enum MergeOutcome {
    /// マージした（マージの commit）
    Merged(String),
    /// 中身はすでにブランチに入っていた（何もしていない）
    AlreadyMerged,
    /// 衝突したので何も変えていない
    Conflict(ReplayConflict),
    /// ブランチを開いている worktree（場所）に未コミットの変更（パス）があるので何も変えていない。
    /// 進めると上書きされる、管理していないファイル・ignore されたファイルも含む
    Dirty(PathBuf, Vec<String>),
}

/// 統合ツリーや PR ブランチの材料になる Change。
#[derive(Debug, Clone)]
pub struct StackItem {
    pub id: i64,
    pub change_id: String,
    pub title: String,
    pub base_rev: String,
    pub head_rev: String,
}

#[derive(Debug, Clone)]
pub struct Integration {
    pub base_rev: String,
    pub head: String,
    /// Change ごとの結果。Err は衝突したファイル。
    pub results: Vec<(i64, std::result::Result<(), Vec<String>>)>,
}

/// `.` から `exclude` を除く pathspec。
fn pathspec(exclude: &[String]) -> Vec<String> {
    let mut v = vec![".".to_string()];
    v.extend(exclude.iter().map(|e| format!(":(exclude){e}")));
    v
}

#[cfg(test)]
mod tests;
