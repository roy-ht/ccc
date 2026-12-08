//! Epic の成果のマージと、フィーチャーブランチの載せ替え（specs/ccc2/feature-branches.md）を git の標準機能だけで扱う。
//!
//! - Epic の作業場所は `git worktree` で作り、ブランチは `ccc/<board-id>/epic-<id>`
//! - 当て先のブランチへの積み直しと載せ替えは、作業ディレクトリを使わずに
//!   `git merge-tree --write-tree` と `git commit-tree` だけで作る（ユーザーの作業を汚さない）

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
mod shared;
mod triage;
pub use shared::*;
pub use triage::*;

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

    /// remote の URL（`git remote get-url`。手元の設定を読むだけで、通信はしない）。
    pub fn remote_url(&self, name: &str) -> Option<String> {
        self.git(&["remote", "get-url", name])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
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

    /// ブランチを作らずに、`rev` のコミットで worktree を作る（detached HEAD。他の人の PR のレビュー用）。
    /// もうあればそのまま。
    pub fn create_detached_worktree(&self, path: &Path, rev: &str) -> Result<()> {
        if path.join(".git").exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| GitError(e.to_string()))?;
        }
        let rev = self.rev(rev)?;
        self.git(&[
            "worktree",
            "add",
            "--detach",
            &path.display().to_string(),
            &rev,
        ])
        .map(|_| ())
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

    /// git の設定（このリポジトリから見える `commit.gpgsign`）で、コミットに署名することになっているか。
    pub fn wants_signing(&self) -> Result<bool> {
        let out = self.run(&["config", "--type=bool", "--get", "commit.gpgsign"], &[])?;
        match out.code {
            0 => Ok(out.stdout.trim() == "true"),
            1 => Ok(false), // 設定が無い
            _ => Err(GitError(format!(
                "commit.gpgsign の設定を読めません: {}",
                out.stderr.trim()
            ))),
        }
    }

    /// `tree` からコミットを作る。
    ///
    /// `sign` が true で、git の設定の `commit.gpgsign` が true なら、`-S` で署名する
    /// （`git commit-tree` は `commit.gpgsign` を読まないため。鍵・方式・プログラムは
    /// `user.signingkey`・`gpg.format`・`gpg.program` などの設定のまま git に任せる）。
    /// 署名できなければ、署名なしのコミットは作らずに理由を返す。
    /// 署名するかを呼ぶ側で選べるのは、人間が見るブランチに入るコミットだけ署名するため
    /// （統合ツリーや試しの積み直しは、作り直すたびに gpg を呼ぶことになるので署名しない）。
    fn commit_tree(
        &self,
        tree: &str,
        parents: &[&str],
        message: &str,
        author: Option<&Author>,
        sign: bool,
    ) -> Result<String> {
        let sign = sign && self.wants_signing()?;
        let mut args = vec!["commit-tree", tree];
        if sign {
            args.push("-S");
        }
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
        if !sign {
            let out = self.run(&args, &env)?;
            if !out.ok {
                return Err(GitError(format!("commit-tree: {}", out.stderr.trim())));
            }
            return Ok(out.stdout.trim().to_string());
        }
        let out = raw_detached(&self.root, &args, &env, sign_timeout())?;
        if !out.ok {
            return Err(GitError(format!(
                "コミットに署名できません（git の設定で commit.gpgsign が true。署名なしのコミットは作っていません）: {}",
                sign_failure_reason(&out)
            )));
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

    /// ref を消す（無ければ何もしない）。
    pub fn delete_ref(&self, name: &str) -> Result<()> {
        if self.try_rev(name).is_none() {
            return Ok(());
        }
        self.git(&["update-ref", "-d", name]).map(|_| ())
    }

    /// 選んだ Change を `base_rev` の上に積み直す（trailer 付き）。
    /// 積めたら先頭の commit、衝突したらその場所を返す（どちらも参照は動かさない）。
    ///
    /// - Change の commit は first-parent をたどって 1 つずつ積む。競合の解消の Epic のブランチは
    ///   「統合ツリーの上で元の Change を合わせたマージの commit」なので、マージの commit の
    ///   第 1 親からの差分（元の変更＋解消）だけを積み、第 2 親側の元の commit は積まない
    /// - ただし、Epic のブランチがほかのブランチ（PR のブランチへの main など）を取り込んだマージの commit は、
    ///   取り込んだ側を第 2 親として残す（`imported_parents`。取り込んだ記録が当て先の歴史に残る）
    /// - 1 つずつでは積めないとき（途中の commit が衝突するなど）は、Change 全体を 1 つの commit にまとめて
    ///   3-way merge で積む（統合ツリーと同じ判定）。それでも衝突したら、衝突として返す
    /// - 起点は記録した分岐の時点だが、Epic のブランチが当て先を取り込んで実際の分かれ目が進んでいれば、
    ///   進んだ方を使う（`change_base`。ふつうの git merge と同じ判定になる）
    ///
    /// `sign` は作るコミットに署名するか（`commit_tree` を参照）。
    fn replay(
        &self,
        base_rev: &str,
        changes: &[StackItem],
        sign: bool,
    ) -> Result<std::result::Result<String, ReplayConflict>> {
        let mut acc = base_rev.to_string();
        for c in changes {
            match self.replay_one(&acc, c, sign)? {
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
        sign: bool,
    ) -> Result<std::result::Result<String, ReplayConflict>> {
        let head = self.rev(&c.head_rev)?;
        let mb = self.change_base(&c.base_rev, onto, &head)?;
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
            let kept = self.imported_parents(&commit.rev, &acc)?;
            if tree == self.tree_of(&acc)? && kept.is_empty() {
                continue; // 既に入っている変更
            }
            let (author, body) = self.author_of(&commit.rev)?;
            let msg = if c.change_id.is_empty() {
                body
            } else {
                with_trailer(&body, &c.change_id)
            };
            let mut parents = vec![acc.as_str()];
            parents.extend(kept.iter().map(String::as_str));
            acc = self.commit_tree(&tree, &parents, &msg, Some(&author), sign)?;
        }
        if stepwise {
            return Ok(Ok(acc));
        }
        // Change 全体を 1 つにまとめて積む（取り込んだ側の親は、まとめたコミットの親として残す）
        let mut kept_all: Vec<String> = vec![];
        for commit in self.first_parent_commits(&mb, &head)? {
            for k in self.imported_parents(&commit.rev, onto)? {
                if !kept_all.contains(&k) {
                    kept_all.push(k);
                }
            }
        }
        let kept_all = self.independent(&kept_all)?;
        match self.merge_tree(&mb, onto, &head)? {
            Merged::Clean(tree) => {
                if tree == self.tree_of(onto)? && kept_all.is_empty() {
                    return Ok(Ok(onto.to_string()));
                }
                let (author, _) = self.author_of(&head)?;
                let msg = if c.change_id.is_empty() {
                    c.title.clone()
                } else {
                    with_trailer(&c.title, &c.change_id)
                };
                let mut parents = vec![onto];
                parents.extend(kept_all.iter().map(String::as_str));
                Ok(Ok(self.commit_tree(
                    &tree,
                    &parents,
                    &msg,
                    Some(&author),
                    sign,
                )?))
            }
            Merged::Conflict(files) => Ok(Err(ReplayConflict {
                change: c.id,
                title: c.title.clone(),
                commit: head[..8].to_string(),
                files,
            })),
        }
    }

    /// マージのコミット `rev` の第 2 親以降のうち、積み直したコミットの親として残すもの。
    ///
    /// Epic のブランチが、ほかのブランチ（PR のブランチに main を取り込むなど）を git merge したときの
    /// 取り込んだ側の履歴を残す（落とすと、取り込んだ記録が消え、GitHub は PR がまだ衝突していると判断する）。
    /// 次のどちらかに当たる親は残さない（今までどおり、第 1 親からの差分だけを積む）。
    /// - すでに `onto`（積む先）の祖先（当て先を取り込んだだけ。歴史をまっすぐに保つ）
    /// - ccc2 のブランチ（`ccc/` で始まるもの）からしかたどれない（競合の解消の Epic が合わせた元の Change など。
    ///   元の Change の commit は積まない）。ただし、その親の側の first-parent にある、ほかのブランチを取り込んだ
    ///   マージの commit の取り込んだ側は残す（main を取り込んだ Epic の成果を、解消の Epic が合わせたときなど）
    fn imported_parents(&self, rev: &str, onto: &str) -> Result<Vec<String>> {
        let mut kept = vec![];
        self.collect_imported(rev, onto, &mut kept)?;
        self.independent(&kept)
    }

    fn collect_imported(&self, rev: &str, onto: &str, kept: &mut Vec<String>) -> Result<()> {
        let line = self.git(&["rev-list", "--parents", "-n", "1", rev])?;
        for p in line.split_whitespace().skip(2) {
            let anc = self.run(&["merge-base", "--is-ancestor", p, onto], &[])?;
            match anc.code {
                0 => continue,
                1 => {}
                _ => return Err(GitError(format!("merge-base: {}", anc.stderr.trim()))),
            }
            let refs = self.git(&[
                "for-each-ref",
                "--format=%(refname)",
                "--contains",
                p,
                "refs/heads",
                "refs/remotes",
            ])?;
            if refs.lines().any(|r| !is_ccc_ref(r.trim())) {
                if !kept.iter().any(|k| k == p) {
                    kept.push(p.to_string());
                }
                continue;
            }
            let merges = self.git(&[
                "rev-list",
                "--first-parent",
                "--merges",
                p,
                &format!("^{onto}"),
            ])?;
            for m in merges.lines() {
                self.collect_imported(m.trim(), onto, kept)?;
            }
        }
        Ok(())
    }

    /// `revs` から、ほかのどれかの祖先になっているものを除く（親を重ねない）。
    fn independent(&self, revs: &[String]) -> Result<Vec<String>> {
        if revs.len() < 2 {
            return Ok(revs.to_vec());
        }
        let mut args = vec!["merge-base", "--independent"];
        args.extend(revs.iter().map(String::as_str));
        let out = self.git(&args)?;
        let keep: Vec<&str> = out.split_whitespace().collect();
        Ok(revs
            .iter()
            .filter(|r| keep.contains(&r.as_str()))
            .cloned()
            .collect())
    }

    /// `changes` を `base` の先頭の上に積み直したときに衝突するか（参照は動かさない）。
    /// 衝突しなければ None。統合ツリーで衝突が解けたように見えるときに、マージで衝突した Change の印を
    /// 消してよいかを確かめるのに使う。
    pub fn replay_conflict(
        &self,
        base: &str,
        changes: &[StackItem],
    ) -> Result<Option<ReplayConflict>> {
        // 試しに積むだけ（作ったコミットは捨てる）なので署名しない
        Ok(self.replay(&self.rev(base)?, changes, false)?.err())
    }

    /// Change（`recorded..head`）を `onto` に合わせるときの基準（3-way merge の起点）。
    ///
    /// ふつうは記録した分岐の時点 `recorded` を使う。ただし Epic のブランチが途中で当て先を取り込んだ
    /// （git merge した）ときは、実際の分かれ目 `git merge-base onto head` が `recorded` より先へ進んでいる。
    /// そのときは進んだ方を使う（古い基準のままだと、取り込みで直した所や、取り込んだ後に当て先と同じ行を
    /// 変えた所が、両側の変更に見えて衝突する）。`recorded` が merge-base の祖先でないとき
    /// （Change を別の Change の上に積んだときなど）は `recorded` のまま。
    pub fn change_base(&self, recorded: &str, onto: &str, head: &str) -> Result<String> {
        let recorded = self.rev(recorded)?;
        let out = self.run(&["merge-base", onto, head], &[])?;
        let mb = out.stdout.trim();
        if !out.ok || mb.is_empty() || mb == recorded {
            return Ok(recorded); // 共通の祖先が無い・同じ
        }
        let anc = self.run(&["merge-base", "--is-ancestor", &recorded, mb], &[])?;
        match anc.code {
            0 => Ok(mb.to_string()),
            1 => Ok(recorded),
            _ => Err(GitError(format!("merge-base: {}", anc.stderr.trim()))),
        }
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

    /// Change を、ブランチ `branch`（Epic の当て先）の今の先頭の上に積み直す（参照は動かさない）。
    /// 積めたら `Prepared`（積む前の先頭と、積み直した先頭）、衝突したら `Err` に場所を返す。
    /// 中身がすでに入っていれば、積み直した先頭は積む前の先頭と同じになる。
    pub fn prepare_merge(
        &self,
        branch: &str,
        changes: &[StackItem],
    ) -> Result<std::result::Result<Prepared, ReplayConflict>> {
        let full = format!("refs/heads/{branch}");
        let base_rev = self
            .try_rev(&full)
            .ok_or_else(|| GitError(format!("ブランチ {branch} がありません")))?;
        Ok(self
            .replay(&base_rev, changes, true)?
            .map(|head| Prepared { base_rev, head }))
    }

    /// ブランチ `branch` を `from` から `to` へ進める（fast-forward。`to` は `from` の子孫）。
    /// - `branch` がどこかの worktree で開かれていれば、その作業ディレクトリに未コミットの変更が無いときだけ
    ///   `git merge --ff-only` で進める（変更があれば何も変えずに `Dirty`。進めると上書きされる管理していないファイルも含む）。
    ///   開かれていなければ参照だけを進める
    /// - 途中でほかの誰かが `branch` を進めていたら `Moved`（何も変えない。積み直しからやり直す）
    pub fn advance_branch(&self, branch: &str, from: &str, to: &str) -> Result<Advance> {
        let full = format!("refs/heads/{branch}");
        if self.try_rev(&full).as_deref() != Some(from) {
            return Ok(Advance::Moved);
        }
        match self.worktree_of(&full)? {
            Some(dir) => {
                let wt = Repo { root: dir.clone() };
                let dirty = wt.blocking_changes(from, to)?;
                if !dirty.is_empty() {
                    return Ok(Advance::Dirty(dir, dirty));
                }
                let out = wt.run(&["merge", "--ff-only", "-q", to], &[])?;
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
                self.git(&["update-ref", &full, to, from])?;
            }
        }
        Ok(Advance::Done)
    }

    /// Change を、ブランチ `branch`（Epic の当て先）へマージする（積み直してから fast-forward で進める。
    /// Change を入れるマージの commit は作らず、歴史をまっすぐにする（Epic のブランチがほかのブランチを
    /// 取り込んだマージの commit は、取り込んだ側の親を残して積み直す。`replay` を参照）。どの Epic の成果かは `Ccc-Change` trailer で分かる）。
    ///
    /// - 衝突したら何も変えずに `MergeOutcome::Conflict` を返す
    /// - 開いている作業ディレクトリに未コミットの変更があれば何も変えずに `Dirty`（`advance_branch`）
    pub fn merge_into_branch(&self, branch: &str, changes: &[StackItem]) -> Result<MergeOutcome> {
        let p = match self.prepare_merge(branch, changes)? {
            Ok(p) => p,
            Err(c) => return Ok(MergeOutcome::Conflict(c)),
        };
        if p.head == p.base_rev {
            return Ok(MergeOutcome::AlreadyMerged);
        }
        Ok(match self.advance_branch(branch, &p.base_rev, &p.head)? {
            Advance::Done => MergeOutcome::Merged(p.head),
            Advance::Dirty(dir, files) => MergeOutcome::Dirty(dir, files),
            Advance::Moved => {
                return Err(GitError(format!(
                    "マージの途中で {branch} が動きました（もう一度試してください）"
                )));
            }
        })
    }

    /// フィーチャーブランチ `branch` を `onto` の上に載せ替える（`git rebase --onto <onto> <fork> <branch>` と同じ結果を、
    /// 作業ディレクトリを使わずに作る）。載せ替えるのは `fork`（分岐の時点）より後の、first-parent でたどったコミット。
    ///
    /// - 積めたら古い先頭を `backup`（`refs/ccc/...`）に残し、ブランチを新しい先頭に動かす（開いている作業ディレクトリも、
    ///   未コミットの変更が無いときだけ一緒に動かす）
    /// - 衝突したら何も変えずに `Conflict`。未コミットの変更があれば何も変えずに `Dirty`
    pub fn restack_branch(
        &self,
        branch: &str,
        fork: &str,
        onto: &str,
        backup: &str,
    ) -> Result<Restack> {
        let full = format!("refs/heads/{branch}");
        let old = self
            .try_rev(&full)
            .ok_or_else(|| GitError(format!("ブランチ {branch} がありません")))?;
        let onto_rev = self.rev(onto)?;
        let fork_rev = self.rev(fork)?;
        if fork_rev == onto_rev {
            return Ok(Restack::UpToDate(old));
        }
        let item = StackItem {
            id: 0,
            change_id: String::new(), // 載せ替えでは説明を変えない
            title: format!("{branch} の載せ替え"),
            base_rev: fork_rev,
            head_rev: old.clone(),
        };
        let new = match self.replay(&onto_rev, std::slice::from_ref(&item), true)? {
            Ok(n) => n,
            Err(c) => return Ok(Restack::Conflict(c)),
        };
        if let Some(dir) = self.worktree_of(&full)? {
            let wt = Repo { root: dir.clone() };
            let dirty = wt.blocking_changes(&old, &new)?;
            if !dirty.is_empty() {
                return Ok(Restack::Dirty(dir, dirty));
            }
            if !wt.uncommitted()?.is_empty() {
                return Ok(Restack::Dirty(dir, wt.uncommitted()?));
            }
            self.update_ref(backup, &old)?;
            let out = wt.run(&["reset", "--keep", "-q", &new], &[])?;
            if !out.ok {
                return Err(GitError(format!(
                    "{} で {branch} を載せ替えられません: {}",
                    dir.display(),
                    out.stderr.trim()
                )));
            }
        } else {
            self.update_ref(backup, &old)?;
            self.git(&["update-ref", &full, &new, &old])?;
        }
        Ok(Restack::Done {
            old,
            new,
            onto: onto_rev,
        })
    }

    /// 載せ替えの衝突を直す worktree で、`fork..head` のコミットを今の先頭の上に積む途中にする（`git cherry-pick`）。
    /// 衝突したファイルを返す（空なら最後まで積めた）。
    ///
    /// 積むのは first-parent でたどったコミットだけ（`restack_branch` と同じ）。ブランチにマージのコミット
    /// （ほかのブランチや当て先を取り込んだもの）があれば、それは第 1 親からの差分として積み（`-m 1`）、
    /// 取り込んだ側のコミットは 1 つずつは積まない。積むと空になるコミット（当て先から入った変更だけのもの）は落とす。
    /// 取り込んだ側の親は、直しを終えた後に `restore_imported_parents` で付け直す。
    /// マージのコミットが無いブランチは、今までどおり `fork..head` をそのまま積む。
    pub fn start_cherry_pick(&self, fork: &str, head: &str) -> Result<Vec<String>> {
        let commits = self.first_parent_commits(fork, head)?;
        let mut has_merge = false;
        for c in &commits {
            if self.parents(&c.rev)?.len() > 1 {
                has_merge = true;
                break;
            }
        }
        let range = format!("{fork}..{head}");
        let mut args = vec!["-c", "core.editor=true", "cherry-pick", "--allow-empty"];
        if has_merge {
            args.extend(["-m", "1", "--empty=drop"]);
            args.extend(commits.iter().map(|c| c.rev.as_str()));
        } else {
            args.push(&range);
        }
        let out = self.run(&args, &[])?;
        if out.ok {
            return Ok(vec![]);
        }
        let files: Vec<String> = self
            .git(&["diff", "--name-only", "--diff-filter=U"])?
            .lines()
            .map(str::to_string)
            .collect();
        if files.is_empty() {
            return Err(GitError(format!("cherry-pick: {}", out.stderr.trim())));
        }
        Ok(files)
    }

    /// コミットの親（第 1 親が先頭）。
    fn parents(&self, rev: &str) -> Result<Vec<String>> {
        Ok(self
            .git(&["rev-list", "--parents", "-n", "1", rev])?
            .split_whitespace()
            .skip(1)
            .map(str::to_string)
            .collect())
    }

    /// 載せ替えの直し（`start_cherry_pick` で `fork..old` を `start` の上に積み、衝突を直した結果 `new`）に、
    /// 元のブランチのマージのコミットが取り込んでいた側の親を付け直す（`imported_parents` と同じ考え方。
    /// 当て先の祖先になっている親・ccc2 のブランチからしかたどれない親は付けない）。作り直した先頭を返す（参照は動かさない）。
    ///
    /// - `start..new` の first-parent のコミットのうち、元のマージのコミットを積んだもの（作者・作者の日時・説明が同じ）を
    ///   作り直して親を足す。その後のコミットも、中身と説明を変えずに親だけ付け替えて作り直す
    /// - 対応するコミットが見つからない（直しの中で落とした・まとめた）マージの、取り込んだ側の親は、先頭を作り直して足す
    /// - 元のブランチにマージのコミットが無い・足す親が無いときは `new` をそのまま返す
    pub fn restore_imported_parents(
        &self,
        fork: &str,
        old: &str,
        start: &str,
        new: &str,
    ) -> Result<String> {
        let mut merges = vec![];
        for c in self.first_parent_commits(fork, old)? {
            if self.parents(&c.rev)?.len() > 1 {
                let (a, body) = self.author_of(&c.rev)?;
                merges.push((c.rev, (a.name, a.email, a.date, body)));
            }
        }
        if merges.is_empty() {
            return Ok(new.to_string());
        }
        let mut acc = start.to_string();
        let mut changed = false;
        for c in self.first_parent_commits(start, new)? {
            let (author, body) = self.author_of(&c.rev)?;
            let key = (
                author.name.clone(),
                author.email.clone(),
                author.date.clone(),
                body.clone(),
            );
            let own = self.parents(&c.rev)?;
            let mut extra = vec![];
            if let Some(i) = merges.iter().position(|(_, k)| *k == key) {
                let (m, _) = merges.remove(i);
                extra = self.imported_parents(&m, &acc)?;
                extra.retain(|k| !own.contains(k));
            }
            if extra.is_empty() && !changed {
                acc = c.rev;
                continue;
            }
            let mut parents: Vec<&str> = vec![acc.as_str()];
            parents.extend(own.iter().skip(1).map(String::as_str));
            parents.extend(extra.iter().map(String::as_str));
            acc = self.commit_tree(&self.tree_of(&c.rev)?, &parents, &body, Some(&author), true)?;
            changed = true;
        }
        // 対応するコミットが見つからなかったマージの、取り込んだ側の親は先頭に足す
        let mut rest: Vec<String> = vec![];
        for (m, _) in &merges {
            for k in self.imported_parents(m, &acc)? {
                if !rest.contains(&k) {
                    rest.push(k);
                }
            }
        }
        let rest = self.independent(&rest)?;
        if rest.is_empty() || acc == start {
            return Ok(acc);
        }
        let (author, body) = self.author_of(&acc)?;
        let own = self.parents(&acc)?;
        let mut parents: Vec<&str> = own.iter().map(String::as_str).collect();
        parents.extend(rest.iter().map(String::as_str));
        self.commit_tree(&self.tree_of(&acc)?, &parents, &body, Some(&author), true)
    }

    /// `rev` を一時の worktree（`dir`。終わったら消す）に取り出し、`cmd`（空白で区切った引数。シェルを介さない）を流す。
    /// `prepare` は取り出した直後に呼ぶ（共有するディレクトリのリンクを置くなど）。
    /// `timeout` を過ぎたら止めて失敗とする。結果と出力の末尾（`tail_lines` 行）を返す。
    pub fn run_check(
        &self,
        rev: &str,
        dir: &Path,
        cmd: &str,
        timeout: std::time::Duration,
        tail_lines: usize,
        prepare: &dyn Fn(&Path),
    ) -> Result<CheckOutcome> {
        let args: Vec<&str> = cmd.split_whitespace().collect();
        let Some((prog, rest)) = args.split_first() else {
            return Ok(CheckOutcome {
                ok: true,
                tail: String::new(),
            });
        };
        if dir.exists() {
            let _ = self.run(
                &["worktree", "remove", "--force", &dir.display().to_string()],
                &[],
            );
        }
        let d = dir.display().to_string();
        self.git(&["worktree", "add", "--detach", "-q", &d, rev])?;
        prepare(dir);
        let log = dir.join(".ccc2-check.log");
        let result = (|| -> Result<CheckOutcome> {
            let f = std::fs::File::create(&log).map_err(|e| GitError(e.to_string()))?;
            let f2 = f.try_clone().map_err(|e| GitError(e.to_string()))?;
            let mut child = Command::new(prog)
                .args(rest)
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(f)
                .stderr(f2)
                .spawn()
                .map_err(|e| GitError(format!("{prog} を起動できません: {e}")))?;
            let deadline = std::time::Instant::now() + timeout;
            let status = loop {
                if let Some(st) = child.try_wait().map_err(|e| GitError(e.to_string()))? {
                    break Some(st);
                }
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            };
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(tail_lines)..].join("\n");
            Ok(match status {
                Some(st) => CheckOutcome {
                    ok: st.success(),
                    tail,
                },
                None => CheckOutcome {
                    ok: false,
                    tail: format!(
                        "{tail}\n（{} 秒で終わらなかったので止めました）",
                        timeout.as_secs()
                    ),
                },
            })
        })();
        let _ = self.run(&["worktree", "remove", "--force", &d], &[]);
        result
    }

    /// この作業ディレクトリを `from` から `to` へ進める妨げになる、コミットされていない変更（パスの一覧）。
    /// - 管理しているファイルの未コミットの変更（どのファイルでも。人間の作業を壊さないため）
    /// - `from..to` で変わるファイルと重なる、管理していないファイル・ignore されたファイル
    ///   （進めると上書きされるか、git が進めるのを拒むもの）。重なるのは次のとき:
    ///   同じパス・その下に変わるファイルがあるディレクトリ・変わるパスの下にあるもの・
    ///   変わるパスの親の場所にあるファイル（`a/b` を足すのに `a` がファイルとしてある）
    fn blocking_changes(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let mut out: Vec<String> = self
            .git(&["status", "--porcelain", "--untracked-files=no"])?
            .lines()
            .filter_map(|l| l.get(3..))
            .map(|p| p.trim_matches('"').to_string())
            .collect();
        let touched: Vec<String> = self
            .git(&["diff", "--name-only", "--no-renames", "-z", from, to])?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
        if touched.is_empty() {
            return Ok(out);
        }
        let mut push = |p: String| {
            if !out.contains(&p) {
                out.push(p);
            }
        };
        let mut args = vec![
            "status",
            "--porcelain",
            "-z",
            "--ignored=matching",
            "--untracked-files=all",
            "--",
        ];
        args.extend(touched.iter().map(String::as_str));
        // git の pathspec はディレクトリを文字列の前方一致で選ぶ（`gcp/localdev/x` で `gcp/local/` も出る）ので、
        // 返ったエントリのうち、変わるパスと本当に重なるものだけを数える
        for e in self.git(&args)?.split('\0') {
            if let Some(p) = e.strip_prefix("?? ").or_else(|| e.strip_prefix("!! "))
                && touched.iter().any(|t| overlaps(p, t))
            {
                push(p.to_string());
            }
        }
        // 変わるパスの親の場所にあるファイル（git status の pathspec では出ない）。
        // 管理しているファイルなら、そのパスも変わる（消える）ので touched に入っている
        for t in &touched {
            for (i, _) in t.match_indices('/') {
                let parent = &t[..i];
                if touched.iter().any(|x| x == parent) {
                    continue;
                }
                if std::fs::symlink_metadata(self.root.join(parent)).is_ok_and(|m| !m.is_dir()) {
                    push(parent.to_string());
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

    /// このリポジトリの worktree の一覧（本体を含む。`git worktree list --porcelain`）。
    pub fn worktrees(&self) -> Result<Vec<WorktreeEntry>> {
        let out = self.git(&["worktree", "list", "--porcelain"])?;
        let mut list: Vec<WorktreeEntry> = vec![];
        for line in out.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                list.push(WorktreeEntry {
                    path: PathBuf::from(p),
                    ..Default::default()
                });
                continue;
            }
            let Some(e) = list.last_mut() else { continue };
            if let Some(h) = line.strip_prefix("HEAD ") {
                e.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                e.branch = Some(b.trim_start_matches("refs/heads/").to_string());
            } else if line == "bare" {
                e.bare = true;
            } else if line == "locked" || line.starts_with("locked ") {
                e.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                e.prunable = true;
            }
        }
        Ok(list)
    }

    /// コミットされていない変更（変更・追加・削除・未追跡のファイル。submodule の中の変更も含む）。
    /// `.gitignore` されたものは含めない（それは `ignored_files`）。
    pub fn uncommitted(&self) -> Result<Vec<String>> {
        Ok(self
            .git(&[
                "status",
                "--porcelain",
                "--ignore-submodules=none",
                "--untracked-files=all",
            ])?
            .lines()
            .filter(|l| l.len() > 3)
            .map(|l| l[3..].trim_matches('"').to_string())
            .collect())
    }

    /// `.gitignore` されたファイル・ディレクトリ（ビルド結果など）。
    pub fn ignored_files(&self) -> Result<Vec<String>> {
        Ok(self
            .git(&[
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=normal",
            ])?
            .lines()
            .filter_map(|l| l.strip_prefix("!! "))
            .map(|p| p.trim_matches('"').to_string())
            .collect())
    }

    /// `head` のコミットのうち、消すと失われるもの（ほかのブランチ・タグ・リモートの参照からたどれず、
    /// `keep` のどのブランチにも同じ内容のコミットが無いもの。同じ内容かは `git cherry` で見る）。
    /// `own` は `head` 自身のブランチ（ほかのブランチとして数えない）。
    pub fn commits_only_in(
        &self,
        head: &str,
        own: Option<&str>,
        keep: &[&str],
    ) -> Result<Vec<Commit>> {
        self.commits_only_in_except(head, own, &[], keep)
    }

    /// `commits_only_in` と同じだが、`also` のコミット（Change の先頭など）からたどれるものも失われないものとして除く。
    /// `also` のうちリポジトリに無いものは使わない。
    pub fn commits_only_in_except(
        &self,
        head: &str,
        own: Option<&str>,
        also: &[String],
        keep: &[&str],
    ) -> Result<Vec<Commit>> {
        let mut args = vec!["rev-list".to_string(), head.to_string(), "--not".into()];
        args.extend(also.iter().filter_map(|r| self.try_rev(r)));
        if let Some(b) = own {
            args.push(format!("--exclude={b}"));
        }
        args.extend(["--branches", "--tags", "--remotes"].map(String::from));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut risky: Vec<String> = self.git(&args)?.lines().map(str::to_string).collect();
        for k in keep {
            if risky.is_empty() {
                break;
            }
            if self.try_rev(k).is_none() {
                continue;
            }
            // 「-」は同じ内容のコミットが k にあるもの
            let same: Vec<String> = self
                .git(&["cherry", k, head])?
                .lines()
                .filter_map(|l| l.strip_prefix("- "))
                .map(str::to_string)
                .collect();
            risky.retain(|c| !same.contains(c));
        }
        let mut out = vec![];
        for c in risky {
            let subject = self.git(&["log", "-1", "--format=%s", &c])?;
            out.push(Commit {
                rev: c,
                subject: subject.trim().to_string(),
            });
        }
        Ok(out)
    }

    /// worktree をブランチごと消す。submodule がある・ロックされている worktree も消す（`--force` を 2 回）。
    /// 場所がもう無ければ、git の記録だけを片付ける。ブランチは `branch` があれば消す。
    pub fn remove_worktree_and_branch(&self, path: &Path, branch: Option<&str>) -> Result<()> {
        if path.exists() {
            self.git(&[
                "worktree",
                "remove",
                "--force",
                "--force",
                &path.display().to_string(),
            ])?;
        } else {
            self.git(&["worktree", "prune"])?;
        }
        if let Some(b) = branch
            && self.try_rev(&format!("refs/heads/{b}")).is_some()
        {
            self.git(&["branch", "-D", b])?;
        }
        Ok(())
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
        let mb = match self.try_rev(&change.base_rev) {
            Some(r) => self.change_base(&r, &base_rev, &head)?,
            None => base_rev.clone(),
        };
        if self.commits(&mb, &head)?.is_empty() {
            return Ok(false); // 中身の無い Change
        }
        // 合わせても base が変わらない = 中身はもう入っている
        match self.merge_tree(&mb, &base_rev, &head)? {
            Merged::Clean(tree) => Ok(tree == self.tree_of(&base_rev)?),
            Merged::Conflict(_) => Ok(false),
        }
    }

    /// ローカルのブランチ `branch` の中身が、すでに `base` に入っているか。入っていれば入り方を返す。
    /// ローカルだけで判定する（fetch などはしない）。`branch` が無ければエラー。
    ///
    /// 次の順に確かめ、どれかに当たれば入ったとみなす。
    /// 1. `branch` の先頭が `base` の祖先（そのままマージされた・fast-forward された）
    /// 2. `branch` だけにあるコミットすべてと同じ内容のコミットが `base` にある（`git cherry`。rebase や cherry-pick）
    /// 3. `branch` を `base` に合わせても `base` が変わらない（squash でまとめてマージされた）
    /// 4. `branch` だけにあるコミットすべてに `Ccc-Change` trailer があり、その Change の id が
    ///    `base` のコミットの説明にある（squash のあと `base` で同じ所が直され、3 で判定できないとき）
    pub fn branch_merged_into(&self, base: &str, branch: &str) -> Result<Option<BranchMerge>> {
        let base_rev = self.rev(base)?;
        let head = self.rev(&format!("refs/heads/{branch}"))?;
        let anc = self.run(&["merge-base", "--is-ancestor", &head, &base_rev], &[])?;
        match anc.code {
            0 => return Ok(Some(BranchMerge::Ancestor)),
            1 => {}
            _ => return Err(GitError(format!("merge-base: {}", anc.stderr.trim()))),
        }
        // 「+」は base に同じ内容のコミットが無いもの、「-」はあるもの
        let cherry = self.git(&["cherry", &base_rev, &head])?;
        let missing: Vec<&str> = cherry
            .lines()
            .filter_map(|l| l.strip_prefix("+ "))
            .collect();
        if missing.is_empty() {
            return Ok(Some(BranchMerge::SameCommits));
        }
        let mb = self.git(&["merge-base", &base_rev, &head])?;
        if let Merged::Clean(tree) = self.merge_tree(mb.trim(), &base_rev, &head)?
            && tree == self.tree_of(&base_rev)?
        {
            return Ok(Some(BranchMerge::Squashed));
        }
        for c in missing {
            let body = self.git(&["log", "-1", "--format=%B", c])?;
            let Some(id) = body
                .lines()
                .rev()
                .find_map(|l| l.strip_prefix(&format!("{TRAILER}: ")))
                .map(str::trim)
            else {
                return Ok(None);
            };
            // id は英数字と「-」だけ（change_id_for）。行全体で比べ、abc が abc-r1 に当たらないようにする
            if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Ok(None);
            }
            let found = self.git(&[
                "log",
                "-1",
                "--format=%H",
                &format!("--grep=^{TRAILER}: {id}$"),
                &base_rev,
            ])?;
            if found.trim().is_empty() {
                return Ok(None);
            }
        }
        Ok(Some(BranchMerge::Squashed))
    }

    /// `prefix`（`ccc/<board>/epic-` など）で始まるローカルのブランチと、その先頭のコミット。
    pub fn branches_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let pattern = format!("refs/heads/{prefix}*");
        Ok(self
            .git(&[
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                &pattern,
            ])?
            .lines()
            .filter_map(|l| {
                let (rev, name) = l.split_once(' ')?;
                let name = name.strip_prefix("refs/heads/")?;
                name.starts_with(prefix)
                    .then(|| (name.to_string(), rev.to_string()))
            })
            .collect())
    }

    /// ローカルのブランチの名前を変える（worktree で開いていても、その worktree ごと付け替わる）。
    pub fn rename_branch(&self, from: &str, to: &str) -> Result<()> {
        self.git(&["branch", "-m", from, to]).map(|_| ())
    }

    /// 2 つのコミットの merge-base。
    pub fn merge_base(&self, a: &str, b: &str) -> Result<String> {
        Ok(self.git(&["merge-base", a, b])?.trim().to_string())
    }

    /// コミットの時刻（コミッターの時刻。ミリ秒）。
    pub fn commit_time_ms(&self, rev: &str) -> Result<i64> {
        let out = self.git(&["log", "-1", "--format=%ct", rev])?;
        out.trim()
            .parse::<i64>()
            .map(|s| s * 1000)
            .map_err(|e| GitError(format!("コミットの時刻を読めません: {e}")))
    }

    /// ローカルのブランチを消す（中身がほかに入ったと確かめてから使う。`-D` で消す）。
    /// どこかの worktree（本体を含む）で開いているブランチは消さず、その場所をエラーにして返す。
    pub fn delete_branch(&self, branch: &str) -> Result<()> {
        let full = format!("refs/heads/{branch}");
        if let Some(p) = self.worktree_of(&full)? {
            return Err(GitError(format!(
                "{} で開かれているので消していません",
                p.display()
            )));
        }
        self.git(&["branch", "-D", branch]).map(|_| ())
    }
}

/// ブランチが基準のブランチに入った入り方（`Repo::branch_merged_into`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchMerge {
    /// ブランチの先頭が基準のブランチの履歴にある
    Ancestor,
    /// 同じ内容のコミットが基準のブランチにある（rebase・cherry-pick）
    SameCommits,
    /// まとめて 1 つのコミットで入った（squash）
    Squashed,
}

impl BranchMerge {
    /// 人間に見せる説明。
    pub fn label(self) -> &'static str {
        match self {
            BranchMerge::Ancestor => "ブランチのコミットがそのまま入っていました",
            BranchMerge::SameCommits => {
                "同じ内容のコミットが入っていました（rebase などでマージされたもの）"
            }
            BranchMerge::Squashed => "変更がまとめて入っていました（squash でマージされたもの）",
        }
    }
}

/// ccc2 が作るブランチ（`ccc/...`）の参照か（ローカルと、リモートの追跡ブランチの両方）。
fn is_ccc_ref(full: &str) -> bool {
    if let Some(b) = full.strip_prefix("refs/heads/") {
        return b.starts_with("ccc/");
    }
    if let Some(r) = full.strip_prefix("refs/remotes/") {
        return r
            .split_once('/')
            .is_some_and(|(_, b)| b.starts_with("ccc/"));
    }
    false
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

/// 署名を待つ長さの既定（秒）。
pub const SIGN_TIMEOUT_SECS: u64 = 30;

/// 署名を待つ長さ。テストなどで `CCC2_SIGN_TIMEOUT_SECS` で変えられる。
fn sign_timeout() -> std::time::Duration {
    let secs = std::env::var("CCC2_SIGN_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(SIGN_TIMEOUT_SECS);
    std::time::Duration::from_secs(secs)
}

/// 署名に失敗した理由（git と gpg の出力から、人間に分かる部分）。
fn sign_failure_reason(out: &Out) -> String {
    let lines: Vec<&str> = out
        .stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("[GNUPG:]"))
        .collect();
    if lines.is_empty() {
        format!("git commit-tree が終了コード {} で終わりました", out.code)
    } else {
        lines.join(" / ")
    }
}

/// 署名するコミットのための git の実行。対話の入力を待って止まらないようにする。
///
/// - `setsid` で新しいセッションにし、端末から切り離す（gpg・ssh-keygen が端末でパスフレーズを尋ねられない）
/// - `GPG_TTY` を渡さない（gpg-agent が ccc2 の端末に pinentry を出さない）
/// - `SSH_ASKPASS_REQUIRE=never`（ssh の署名で、パスフレーズを尋ねる画面を出さない）
/// - それでも `timeout` を過ぎたら、git と、git が呼んだ gpg などをまとめて止めて失敗にする
///   （画面でパスフレーズを尋ねる pinentry や、触れるのを待つ鍵など）
fn raw_detached(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: std::time::Duration,
) -> Result<Out> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let mut cmd = local_git(dir);
    cmd.args(args)
        .envs(env.iter().copied())
        .env("LC_ALL", "C")
        .env_remove("GPG_TTY")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: fork と exec の間で呼ぶのは setsid だけ（async-signal-safe）
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| GitError(format!("git を実行できません: {e}")))?;
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() >= deadline => {
                // setsid したので、git のプロセスグループ（= git の pid）に gpg なども入っている
                if let Ok(pid) = i32::try_from(child.id()) {
                    // SAFETY: 自分が起動したプロセスグループにシグナルを送るだけ
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError(format!(
                    "コミットに署名できません（git の設定で commit.gpgsign が true。署名なしのコミットは作っていません）: {} 秒待っても署名が終わりませんでした。gpg・ssh が端末や画面でパスフレーズなどの入力を待っている可能性があります（ccc2 は入力を待てません。gpg-agent に鍵を覚えさせておくなどしてください）",
                    timeout.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => return Err(GitError(format!("git を待てません: {e}"))),
        }
    };
    Ok(Out {
        ok: status.success(),
        code: status.code().unwrap_or(-1),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

#[derive(Debug, Clone)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base_rev: String,
}

/// `git worktree list` の 1 件。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    /// ブランチの名前（`refs/heads/` を除いたもの）。HEAD を切り離していれば None
    pub branch: Option<String>,
    pub bare: bool,
    pub locked: bool,
    /// 場所がもう無い（git の記録だけが残っている）
    pub prunable: bool,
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

/// 積み直した結果（`Repo::prepare_merge`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// 積む前のブランチの先頭
    pub base_rev: String,
    /// 積み直した先頭（中身がすでに入っていれば `base_rev` と同じ）
    pub head: String,
}

/// ブランチを進めた結果（`Repo::advance_branch`）。
#[derive(Debug, Clone, PartialEq)]
pub enum Advance {
    Done,
    /// 開いている作業ディレクトリに未コミットの変更がある（何も変えていない）
    Dirty(PathBuf, Vec<String>),
    /// 途中でブランチが動いた（何も変えていない）
    Moved,
}

/// 載せ替えの結果（`Repo::restack_branch`）。
#[derive(Debug, Clone, PartialEq)]
pub enum Restack {
    Done {
        old: String,
        new: String,
        onto: String,
    },
    /// 分岐の時点がすでに載せ替え先の先頭（何も変えていない。今の先頭を返す）
    UpToDate(String),
    Conflict(ReplayConflict),
    Dirty(PathBuf, Vec<String>),
}

/// マージの前のテストの結果。
#[derive(Debug, Clone, PartialEq)]
pub struct CheckOutcome {
    pub ok: bool,
    /// 出力の末尾
    pub tail: String,
}

/// 当て先のブランチへのマージの結果。
#[derive(Debug, Clone, PartialEq)]
pub enum MergeOutcome {
    /// マージした（進めた後の先頭）
    Merged(String),
    /// 中身はすでにブランチに入っていた（何もしていない）
    AlreadyMerged,
    /// 衝突したので何も変えていない
    Conflict(ReplayConflict),
    /// ブランチを開いている worktree（場所）に未コミットの変更（パス）があるので何も変えていない。
    /// 進めると上書きされる、管理していないファイル・ignore されたファイルも含む
    Dirty(PathBuf, Vec<String>),
}

/// 積み直しの材料になる Change（`change_id` が空なら trailer を付けない）。
#[derive(Debug, Clone)]
pub struct StackItem {
    pub id: i64,
    pub change_id: String,
    pub title: String,
    pub base_rev: String,
    pub head_rev: String,
}

/// `.` から `exclude` を除く pathspec。
/// git status のエントリ `entry`（ディレクトリは `/` で終わる）と、変わるパス `path` が重なるか。
/// 同じパスか、どちらかがもう一方の下にあるとき（スラッシュの区切りで比べる）。
fn overlaps(entry: &str, path: &str) -> bool {
    let e = entry.trim_end_matches('/');
    let under = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
    e == path || under(path, e) || under(e, path)
}

fn pathspec(exclude: &[String]) -> Vec<String> {
    let mut v = vec![".".to_string()];
    v.extend(exclude.iter().map(|e| format!(":(exclude){e}")));
    v
}

#[cfg(test)]
mod tests;
