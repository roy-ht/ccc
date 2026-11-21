//! Diff のレビュー（review_request の kind=diff）の範囲を、依頼の時点のコミットに決める。
//!
//! - 起点: since（`last_review` = 同じ Task の、人間が答えたいちばん新しい Diff のレビューの終点 / コミット）
//!   か base（コミット）。どちらも無ければ Epic のブランチの分岐元
//! - 終点: head（コミット）。無ければ依頼の時点の作業ディレクトリを、ブランチを動かさずに
//!   コミットとして写し取る（コミットしていない変更・まだ git に入れていないファイルも含む）。
//!   写しは worktree ごとの参照 `refs/worktree/ccc2-review/<コミット>` に残す（worktree を消すと一緒に消える）
//! - 名前はすべて依頼の時点でコミットの値（40 桁）にする。後でブランチが進んでも、見る差分は変わらない
//!
//! 作業ディレクトリが git の中に無いとき（試験・手動の Epic など）は、名前をそのまま記録する（前の仕組みと同じ）。

use super::args::opt_str;
use ccc2_board::{Board, Epic, valid_rev};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// 決めた範囲（NewReview にそのまま入れる）。
#[derive(Debug, Default, PartialEq)]
pub(super) struct DiffRange {
    pub base: String,
    pub head: Option<String>,
    pub base_note: String,
    pub head_note: Option<String>,
    pub fork_base: Option<String>,
}

/// since の、前回のレビューを表す値。
pub(super) const LAST_REVIEW: &str = "last_review";

pub(super) fn resolve(
    board: &Board,
    epic: &Epic,
    task_seq: i64,
    args: &Value,
    files: &[String],
) -> Result<DiffRange, String> {
    let since = opt_str(args, "since");
    let base = opt_str(args, "base");
    if since.is_some() && base.is_some() {
        return Err("since と base はどちらか一方だけにしてください（どちらも起点です）".into());
    }
    let fork = epic.base_rev.clone().filter(|f| !f.is_empty());
    let (start, base_note) = match since.or(base) {
        Some(LAST_REVIEW) => {
            let prev = board
                .last_answered_diff_review(epic.id, task_seq)
                .map_err(|e| e.to_string())?
                .ok_or(
                    "この Task には、人間が答えた Diff のレビューがまだありません。since を省くか、コミットを指定してください",
                )?;
            let head = prev.head.clone().ok_or_else(|| {
                format!(
                    "前回のレビュー #{} は終点のコミットを記録していません（前の仕組みの依頼）。since にコミットを指定してください",
                    prev.id
                )
            })?;
            (head, format!("前回のレビュー #{} の時点", prev.id))
        }
        Some(rev) => (rev.to_string(), format!("指定したコミット {rev}")),
        None => (
            fork.clone().ok_or(
                "Epic のブランチの分岐元が分かりません。since か base で比べる起点のコミットを指定してください",
            )?,
            "Epic のブランチの分岐元".to_string(),
        ),
    };
    let head = opt_str(args, "head");
    for r in [Some(start.as_str()), head].into_iter().flatten() {
        if !valid_rev(r) {
            return Err(format!(
                "コミットの名前が使えません（英数字と ._/~^@{{}}-+ だけ・- で始めない）: {r}"
            ));
        }
    }
    let dir = Path::new(epic.effective_dir());
    if !in_git(dir) {
        // 名前をそのまま記録する（説明に名前を重ねて書かない）
        let named = since.or(base).is_some_and(|s| s != LAST_REVIEW);
        return Ok(DiffRange {
            base: start,
            head: head.map(str::to_string),
            base_note: if named {
                "指定したコミット".into()
            } else {
                base_note
            },
            head_note: head.map(|_| "指定したコミット".into()),
            fork_base: fork,
        });
    }
    let base =
        commit_of(dir, &start).ok_or_else(|| format!("起点のコミットが見つかりません: {start}"))?;
    let fork_base = fork.and_then(|f| commit_of(dir, &f).or(Some(f)));
    let (head, head_note) = match head {
        Some(h) => (
            Some(commit_of(dir, h).ok_or_else(|| format!("終点のコミットが見つかりません: {h}"))?),
            Some(format!("指定したコミット {h}")),
        ),
        None => match snapshot(dir, files) {
            Ok((sha, dirty)) => (
                Some(sha),
                Some(if dirty {
                    "依頼の時点の作業ディレクトリ（コミットしていない変更を含む）".to_string()
                } else {
                    "依頼の時点のコミット".to_string()
                }),
            ),
            // 写し取れないときは、前の仕組みと同じく作業ディレクトリの今の中身と比べる
            Err(_) => (None, None),
        },
    };
    Ok(DiffRange {
        base,
        head,
        base_note,
        head_note,
        fork_base,
    })
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    git_env(dir, args, None)
}

fn git_env(dir: &Path, args: &[&str], index: Option<&Path>) -> Option<String> {
    let mut c = ccc2_stack::local_git(dir);
    c.args(args);
    if let Some(i) = index {
        c.env("GIT_INDEX_FILE", i);
    }
    let o = c.output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn in_git(dir: &Path) -> bool {
    dir.is_dir() && git(dir, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true")
}

/// コミットの名前を、コミットの値（40 桁）にする。
fn commit_of(dir: &Path, rev: &str) -> Option<String> {
    git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .filter(|s| !s.is_empty())
}

/// 作業ディレクトリの今の中身を、ブランチ・本来の index を動かさずにコミットにする。
/// 返すのは（コミット, コミットしていない変更があったか）。変更が無ければ HEAD をそのまま返す。
fn snapshot(dir: &Path, files: &[String]) -> Result<(String, bool), String> {
    let index = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .map(PathBuf::from)
    .ok_or("index の場所が分かりません")?;
    let tmp = index.with_file_name(format!("ccc2-review-index-{}", std::process::id()));
    let r = (|| {
        // 本来の index を写して使う（ファイルの状態の記録が生きるので、大きなリポジトリでも速い）
        if index.is_file() {
            std::fs::copy(&index, &tmp).map_err(|e| e.to_string())?;
        }
        let head = commit_of(dir, "HEAD");
        let run = |args: &[&str]| git_env(dir, args, Some(&tmp)).ok_or(format!("git {args:?}"));
        run(&["add", "-A"])?;
        // 見てほしいファイルは、.gitignore にあっても入れる
        let listed: Vec<&str> = files
            .iter()
            .map(String::as_str)
            .filter(|f| Path::new(f).is_file())
            .collect();
        if !listed.is_empty() {
            let mut a = vec!["add", "-f", "--"];
            a.extend(listed);
            run(&a)?;
        }
        let tree = run(&["write-tree"])?;
        if let Some(h) = &head
            && git(
                dir,
                &["rev-parse", "--verify", "--quiet", &format!("{h}^{{tree}}")],
            )
            .as_deref()
                == Some(tree.as_str())
        {
            return Ok((h.clone(), false));
        }
        let mut a = vec![
            "-c",
            "user.name=ccc2",
            "-c",
            "user.email=ccc2@localhost",
            "commit-tree",
            "--no-gpg-sign",
            "-m",
            "ccc2: Diff のレビューの依頼の時点の作業ディレクトリ",
        ];
        if let Some(h) = &head {
            a.extend(["-p", h.as_str()]);
        }
        a.push(&tree);
        let sha = run(&a)?;
        // 写しが git の掃除で消えないように、worktree ごとの参照に残す
        let _ = git(
            dir,
            &[
                "update-ref",
                &format!("refs/worktree/ccc2-review/{sha}"),
                &sha,
            ],
        );
        Ok((sha, true))
    })();
    let _ = std::fs::remove_file(&tmp);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(d: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// 写しはコミットしていない変更・新しいファイル・消したファイルを含み、ブランチと index は動かさない。
    #[test]
    fn snapshot_captures_the_working_tree_without_touching_the_branch() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        run(d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.md"), "一\n").unwrap();
        std::fs::write(d.join("gone.md"), "消す\n").unwrap();
        std::fs::write(d.join(".gitignore"), "ignored.md\n").unwrap();
        run(d, &["add", "-A"]);
        run(d, &["commit", "-qm", "init"]);
        let head = run(d, &["rev-parse", "HEAD"]);
        // 変更が無ければ HEAD そのもの
        assert_eq!(snapshot(d, &[]).unwrap(), (head.clone(), false));

        std::fs::write(d.join("a.md"), "二\n").unwrap();
        std::fs::remove_file(d.join("gone.md")).unwrap();
        std::fs::write(d.join("new.md"), "新\n").unwrap();
        std::fs::write(d.join("ignored.md"), "見て\n").unwrap();
        let listed = d.join("ignored.md").to_string_lossy().into_owned();
        let (sha, dirty) = snapshot(d, &[listed]).unwrap();
        assert!(dirty);
        assert_ne!(sha, head);
        assert_eq!(run(d, &["rev-parse", "HEAD"]), head, "ブランチは動かさない");
        assert_eq!(run(d, &["show", &format!("{sha}:a.md")]), "二");
        assert_eq!(run(d, &["show", &format!("{sha}:new.md")]), "新");
        assert_eq!(run(d, &["show", &format!("{sha}:ignored.md")]), "見て");
        assert!(
            run(d, &["ls-tree", "--name-only", &sha])
                .lines()
                .all(|l| l != "gone.md")
        );
        assert_eq!(
            run(d, &["status", "--porcelain"]).lines().count(),
            3,
            "index は動かさない"
        );
        assert_eq!(
            run(
                d,
                &["rev-parse", &format!("refs/worktree/ccc2-review/{sha}")]
            ),
            sha
        );
        assert_eq!(commit_of(d, "HEAD"), Some(head));
        assert_eq!(commit_of(d, "no-such"), None);
    }
}
