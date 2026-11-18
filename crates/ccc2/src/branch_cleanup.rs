//! 取り込みが済んだ Epic のブランチ（`ccc/<board-id>/epic-<番号>`）と worktree を自動で片付ける
//! （docs/ccc2-epic-branch-cleanup.md）。
//!
//! ccc2 は Change を commit-tree で積み直して取り込むので、Epic のブランチは基準のブランチの祖先にならない。
//! 人間が履歴を書き換えたり、PR を squash でマージしたりもする。そこで「取り込まれたか」は git の祖先関係ではなく、
//! 変更スタックの状態で判定する。
//!
//! 消してよいのは、次をすべて満たすもの（`judge`）。
//! - 自分のアカウント（Task Board）の印 `ccc/<board-id>/` が付いたブランチ。ほかのアカウントのものには触れない
//! - Project の設定で自動の片付けを切っていない
//! - Epic が終わっていて（完了・失敗・中止）、Epic Agent が動いていない
//! - その Epic を base にした、まだ終わっていない Epic が無い
//! - Epic の Change がすべて「取り込み済み」か「取り下げ」で、それを含む Bundle が終わっている
//!   （Change の無い Epic は、基準のブランチにもほかのブランチにも無いコミットを持たない）
//! - Change に入っていないコミット（区切りの Change の後の途中の成果など）が無い
//! - 片付いてから猶予（`GRACE_MS`）が過ぎている（その間は開き直し・やり直しができる）
//! - worktree が残っていれば、コミットされていない変更が無く、残ったファイルがすべて共有・複製したものか
//!   Project の「片付けで消してよいもの」に当たる（Epic の worktree の後始末と同じ判定）
//!
//! 変更スタックの上では片付いているのに、コミットされていない変更などで消せないものは、理由を付けて
//! Main session に 1 度だけ知らせる。消したものは、ブランチの名前と先頭のコミットを Main session に知らせる。

use crate::config::Paths;
use crate::msg::{CccMsg, ccc_msg};
use ccc2_board::*;
use ccc2_stack::{Repo, WorktreeEntry};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 片付いてから自動で消すまでの猶予（3 日）。この間は開き直し・やり直しができる。
pub const GRACE_MS: i64 = 3 * 24 * 3600 * 1000;

/// 消せないことを知らせた印（`<リポジトリ>#<ブランチ>` ごと。値は知らせた理由。同じ理由なら知らせ直さない）。
const KEPT_KEY: &str = "branch_cleanup.kept:";

/// 消したもの。
#[derive(Debug, Clone, PartialEq)]
pub struct Removed {
    pub epic_id: Option<i64>,
    pub title: String,
    pub repo: String,
    pub branch: String,
    /// 消したときのブランチの先頭のコミット（`git branch <branch> <head>` で戻せる）
    pub head: String,
    /// 一緒に片付けた worktree
    pub worktree: Option<String>,
    /// worktree に残っていて、「片付けで消してよいもの」に当たったので一緒に消したもの
    pub cleaned: Vec<String>,
}

/// 変更スタックの上では片付いているが、消せなかったもの。
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub epic_id: Option<i64>,
    pub repo: String,
    pub branch: String,
    pub reason: String,
}

/// 見回りの結果。
#[derive(Debug, Default)]
pub struct Outcome {
    pub removed: Vec<Removed>,
    pub kept: Vec<Kept>,
    /// 確かめられなかったこと（ログに出す）
    pub errors: Vec<String>,
}

/// 1 本のブランチの判定。
#[derive(Debug, PartialEq)]
enum Verdict {
    /// 消してよい。worktree があれば一緒に消す
    Remove {
        worktree: Option<PathBuf>,
        cleaned: Vec<String>,
    },
    /// まだ消さない（取り込みが済んでいない・猶予の間・設定で切っているなど。知らせない）
    Wait,
    /// 変更スタックの上では片付いているが、消すと失われるものがある（理由を知らせる）
    Keep(String),
}

/// 見回る。自分の Task Board の印が付いた Epic のブランチを、各リポジトリで調べて消してよいものを消す。
/// `live` は動いているエージェントの名前、`now` は今の時刻（ミリ秒）。
pub fn patrol(board: &Board, paths: &Paths, live: &HashSet<String>, now: i64) -> Outcome {
    let mut out = Outcome::default();
    let board_id = match board.board_id() {
        Ok(id) => id,
        Err(e) => {
            out.errors.push(format!("Task Board の印を読めません: {e}"));
            return out;
        }
    };
    let prefix = format!("ccc/{board_id}/epic-");
    let ctx = match Ctx::load(board, paths, live, now) {
        Ok(c) => c,
        Err(e) => {
            out.errors.push(e);
            return out;
        }
    };
    for repo in ctx.repos() {
        let branches = match repo.branches_with_prefix(&prefix) {
            Ok(b) => b,
            Err(e) => {
                out.errors.push(format!(
                    "{} のブランチを読めません: {e}",
                    repo.root.display()
                ));
                continue;
            }
        };
        if branches.is_empty() {
            continue;
        }
        let worktrees = repo.worktrees().unwrap_or_default();
        let repo_s = repo.root.display().to_string();
        for (name, head) in branches {
            let Some(id) = name
                .strip_prefix(&prefix)
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<i64>().ok())
            else {
                continue;
            };
            let epic = ctx.epics.iter().find(|e| e.id == id);
            let verdict = match epic {
                Some(e) if e.branch.as_deref() == Some(name.as_str()) => {
                    judge(&ctx, &repo, &worktrees, &name, e)
                }
                // 同じ番号の Epic が別のブランチを使っている（念のため触らない）
                Some(_) => Ok(Verdict::Wait),
                None => judge_orphan(&ctx, &repo, &worktrees, &name, &head),
            };
            let kept_key = format!("{KEPT_KEY}{repo_s}#{name}");
            match verdict {
                Ok(Verdict::Wait) => {}
                Ok(Verdict::Keep(reason)) => {
                    // 同じ理由で知らせ済みなら知らせない
                    if board.get_meta(&kept_key).ok().flatten().as_deref() != Some(reason.as_str())
                    {
                        let _ = board.set_meta(&kept_key, &reason);
                        out.kept.push(Kept {
                            epic_id: epic.map(|e| e.id),
                            repo: repo_s.clone(),
                            branch: name.clone(),
                            reason,
                        });
                    }
                }
                Ok(Verdict::Remove { worktree, cleaned }) => {
                    let res = match &worktree {
                        Some(p) => repo.remove_worktree_and_branch(p, Some(&name)),
                        None => repo.delete_branch(&name),
                    };
                    match res {
                        Ok(()) => {
                            let _ = board.delete_meta(&kept_key);
                            if let Some(e) = epic
                                && let Err(err) = board.set_branch_removed(e.id, &head)
                            {
                                out.errors
                                    .push(format!("Epic #{} に記録できません: {err}", e.id));
                            }
                            out.removed.push(Removed {
                                epic_id: epic.map(|e| e.id),
                                title: epic.map(|e| e.display_title()).unwrap_or_default(),
                                repo: repo_s.clone(),
                                branch: name.clone(),
                                head: head.clone(),
                                worktree: worktree.map(|p| p.display().to_string()),
                                cleaned,
                            });
                        }
                        Err(err) => out.errors.push(format!("{name} を消せません: {err}")),
                    }
                }
                Err(err) => out.errors.push(format!("{name} を確かめられません: {err}")),
            }
        }
    }
    out
}

/// 見回りに使う Task Board の中身。
struct Ctx<'a> {
    board: &'a Board,
    paths: &'a Paths,
    live: &'a HashSet<String>,
    now: i64,
    epics: Vec<Epic>,
    changes: Vec<Change>,
    bundles: Vec<Bundle>,
    projects: Vec<Project>,
}

impl<'a> Ctx<'a> {
    fn load(
        board: &'a Board,
        paths: &'a Paths,
        live: &'a HashSet<String>,
        now: i64,
    ) -> Result<Self, String> {
        let s = |e: ccc2_board::Error| e.to_string();
        Ok(Ctx {
            board,
            paths,
            live,
            now,
            epics: board.list_epics().map_err(s)?,
            changes: board.list_changes().map_err(s)?,
            bundles: board.list_bundles().map_err(s)?,
            projects: board.list_projects().map_err(s)?,
        })
    }

    /// 見回るリポジトリ（ローカルの Project・Change・Epic のもの。本体の場所でそろえる）。
    fn repos(&self) -> Vec<Repo> {
        let mut dirs: Vec<PathBuf> = self
            .projects
            .iter()
            .filter(|p| p.host.is_none())
            .map(|p| PathBuf::from(&p.dir))
            .collect();
        dirs.extend(self.changes.iter().map(|c| PathBuf::from(&c.repo)));
        dirs.extend(
            self.epics
                .iter()
                .filter(|e| e.machine.is_none() && e.branch.is_some())
                .map(|e| PathBuf::from(&e.cwd)),
        );
        let mut seen = HashSet::new();
        let mut out = vec![];
        for d in dirs {
            if !d.is_dir() {
                continue;
            }
            let Some(root) = Repo::discover(&d).ok().and_then(|r| r.main_root().ok()) else {
                continue;
            };
            if seen.insert(root.clone()) {
                out.push(Repo { root });
            }
        }
        out
    }

    fn project(&self, id: Option<i64>) -> Option<&Project> {
        id.and_then(|id| self.projects.iter().find(|p| p.id == id))
    }

    /// このリポジトリを使う Project のどれかが、自動の片付けを切っているか。
    fn repo_cleanup_off(&self, repo: &Repo) -> bool {
        self.projects.iter().filter(|p| p.host.is_none()).any(|p| {
            p.auto_cleanup_off
                && Repo::discover(Path::new(&p.dir))
                    .ok()
                    .and_then(|r| r.main_root().ok())
                    .is_some_and(|r| r == repo.root)
        })
    }
}

/// 変更スタックの上で片付いたか。片付いていれば、片付いた時刻を返す（まだなら None）。
/// `heads` には Epic の Change の先頭を足す（Change に入ったコミットを見分けるため）。
fn settled_at(ctx: &Ctx, e: &Epic, branch: &str, heads: &mut Vec<String>) -> Option<i64> {
    if !e.state.is_finished() {
        return None;
    }
    // 完了した Epic の成果がまだ Change として積まれていない
    if e.state == EpicState::Done && !e.change_registered {
        return None;
    }
    let mine: Vec<&Change> = ctx
        .changes
        .iter()
        .filter(|c| c.epic_id == Some(e.id) || c.branch == branch)
        .collect();
    let mut at = e.finished_at.unwrap_or(e.updated_at);
    for c in &mine {
        if c.state.is_open() {
            return None;
        }
        at = at.max(c.updated_at);
        heads.push(c.head_rev.clone());
    }
    let ids: Vec<i64> = mine.iter().map(|c| c.id).collect();
    for b in ctx
        .bundles
        .iter()
        .filter(|b| b.change_ids.iter().any(|id| ids.contains(id)))
    {
        let finished = match b.state {
            BundleState::Merged | BundleState::Rejected => true,
            // 失敗した Bundle は再挑戦できる。中の Change がすべて片付いていれば、もう作り直さない
            BundleState::Failed => b.change_ids.iter().all(|id| {
                ctx.changes
                    .iter()
                    .find(|c| c.id == *id)
                    .is_none_or(|c| !c.state.is_open())
            }),
            BundleState::Proposed | BundleState::Approved | BundleState::Created => false,
        };
        if !finished {
            return None;
        }
        at = at.max(b.updated_at);
    }
    Some(at)
}

/// Task Board にある Epic のブランチを判定する。
fn judge(
    ctx: &Ctx,
    repo: &Repo,
    worktrees: &[WorktreeEntry],
    branch: &str,
    e: &Epic,
) -> Result<Verdict, String> {
    let project = ctx.project(e.project_id);
    if project.is_some_and(|p| p.auto_cleanup_off)
        || (project.is_none() && ctx.repo_cleanup_off(repo))
    {
        return Ok(Verdict::Wait);
    }
    if ctx.live.contains(&e.agent_name()) {
        return Ok(Verdict::Wait);
    }
    // この Epic のブランチから始める、まだ終わっていない Epic がある
    let as_base = format!("epic:{}", e.id);
    if ctx
        .epics
        .iter()
        .any(|o| o.base.as_deref() == Some(as_base.as_str()) && !o.state.is_finished())
    {
        return Ok(Verdict::Wait);
    }
    let mut heads = vec![];
    let Some(at) = settled_at(ctx, e, branch, &mut heads) else {
        return Ok(Verdict::Wait);
    };
    if ctx.now - at < GRACE_MS {
        return Ok(Verdict::Wait);
    }
    // 基準のブランチ（Epic ごと）に同じ内容のコミットがあれば、失われない
    let base = crate::stack::epic_base_branch(ctx.board, e).unwrap_or_else(|_| "HEAD".into());
    let keep: Vec<&str> = if base == "HEAD" {
        vec![]
    } else {
        vec![base.as_str()]
    };
    let lost = repo
        .commits_only_in_except(branch, Some(branch), &heads, &keep)
        .map_err(|e| e.to_string())?;
    if !lost.is_empty() {
        // 競合の解消で Change の中身が別の Epic のブランチに移った元の Epic は、完了して積んだ時点の成果が
        // Change に入っている（Change の先頭は解消した Epic のものに変わり、元の先頭は記録に残らない）
        let resolved_elsewhere = ctx.changes.iter().any(|c| {
            c.epic_id == Some(e.id)
                && ctx
                    .epics
                    .iter()
                    .any(|o| o.id != e.id && crate::stack::resolves_change(o) == Some(c.id))
        });
        let covered = resolved_elsewhere && e.state == EpicState::Done && e.change_registered;
        if !covered {
            let what = if heads.is_empty() {
                "基準のブランチにもほかのブランチにも無いコミット"
            } else {
                "Change に入っていないコミット"
            };
            return Ok(Verdict::Keep(format!(
                "{what}が {} 件あります（{}）",
                lost.len(),
                short_list(&lost.iter().map(|c| c.subject.clone()).collect::<Vec<_>>())
            )));
        }
    }
    // worktree（Epic のもの）を、後始末と同じ判定で確かめる
    let mine = e.workdir.as_deref().map(Path::new);
    let own_path = ctx.paths.worktree_for(&repo.root, e.id);
    let mut worktree = None;
    let mut cleaned = vec![];
    for w in worktrees
        .iter()
        .filter(|w| w.branch.as_deref() == Some(branch))
    {
        let is_own = w.path == own_path || mine.is_some_and(|m| m.starts_with(&w.path));
        if !is_own || w.path == repo.root {
            return Ok(Verdict::Keep(format!(
                "{} で開かれています（Epic の worktree ではありません）",
                w.path.display()
            )));
        }
        let cleanup = project.map(|p| p.cleanup.clone()).unwrap_or_default();
        match judge_worktree(&w.path, &e.worktree_extras, &cleanup)? {
            Ok(hit) => cleaned = hit,
            Err(reason) => return Ok(Verdict::Keep(reason)),
        }
        worktree = Some(w.path.clone());
    }
    Ok(Verdict::Remove { worktree, cleaned })
}

/// Task Board に無い Epic のブランチ（古い Task Board のものなど）を判定する。
/// Change の記録が無いので、Change を作らなかった Epic と同じく、ほかに無いコミットを持たないものだけ消す。
fn judge_orphan(
    ctx: &Ctx,
    repo: &Repo,
    worktrees: &[WorktreeEntry],
    branch: &str,
    head: &str,
) -> Result<Verdict, String> {
    if ctx.repo_cleanup_off(repo) {
        return Ok(Verdict::Wait);
    }
    let t = repo.commit_time_ms(head).map_err(|e| e.to_string())?;
    if ctx.now - t < GRACE_MS {
        return Ok(Verdict::Wait);
    }
    if let Some(w) = worktrees
        .iter()
        .find(|w| w.branch.as_deref() == Some(branch))
    {
        return Ok(Verdict::Keep(format!(
            "{} で開かれています（Task Board に Epic がありません）",
            w.path.display()
        )));
    }
    let base = ctx
        .board
        .get_meta(&format!("stack.base:{}", repo.root.display()))
        .ok()
        .flatten()
        .filter(|b| !b.is_empty())
        .or_else(|| repo.current_branch());
    let keep: Vec<&str> = base.iter().map(String::as_str).collect();
    let lost = repo
        .commits_only_in(branch, Some(branch), &keep)
        .map_err(|e| e.to_string())?;
    if !lost.is_empty() {
        return Ok(Verdict::Keep(format!(
            "基準のブランチにもほかのブランチにも無いコミットが {} 件あります（{}。Task Board に Epic がありません）",
            lost.len(),
            short_list(&lost.iter().map(|c| c.subject.clone()).collect::<Vec<_>>())
        )));
    }
    Ok(Verdict::Remove {
        worktree: None,
        cleaned: vec![],
    })
}

/// Epic の worktree を片付けてよいか（Epic の後始末と同じ判定）。
/// よければ、一緒に消える「片付けで消してよいもの」を返す。だめなら理由。
/// - 中に別の worktree（サブエージェントのものなど）がある → だめ
/// - コミットされていない変更（変更・追加・削除・未追跡。submodule の中も）がある → だめ
///   （共有・複製で置いたもの `extras` は除く。共有はリンクなので消してもリンク先は残る）
/// - .gitignore されたものが「片付けで消してよいもの」に当たらない → だめ
pub fn judge_worktree(
    path: &Path,
    extras: &[String],
    cleanup: &[String],
) -> Result<std::result::Result<Vec<String>, String>, String> {
    if !path.exists() {
        return Ok(Ok(vec![])); // 場所はもう無い（git の記録だけ片付ける）
    }
    let nested = crate::strays::nested_worktrees(path);
    if !nested.is_empty() {
        let list: Vec<String> = nested.iter().map(|p| p.display().to_string()).collect();
        return Ok(Err(format!(
            "worktree の中に別の worktree があります（{}）",
            short_list(&list)
        )));
    }
    let w = Repo {
        root: path.to_path_buf(),
    };
    let is_extra = |f: &str| {
        let f = f.trim_end_matches('/');
        extras
            .iter()
            .any(|x| f == x || f.starts_with(&format!("{x}/")))
    };
    let changed: Vec<String> = w
        .uncommitted()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|f| !is_extra(f))
        .collect();
    if !changed.is_empty() {
        return Ok(Err(format!(
            "worktree {} にコミットされていない変更が {} 件あります（{}）",
            path.display(),
            changed.len(),
            short_list(&changed)
        )));
    }
    let stray = w.stray_files(extras).map_err(|e| e.to_string())?;
    let (hit, rest): (Vec<String>, Vec<String>) = stray
        .into_iter()
        .filter(|f| !is_extra(f))
        .partition(|f| cleanup_matches_any(cleanup, f));
    if !rest.is_empty() {
        return Ok(Err(format!(
            "worktree {} に、Project の「片付けで消してよいもの」に当たらないファイルが {} 件あります（{}）",
            path.display(),
            rest.len(),
            short_list(&rest)
        )));
    }
    Ok(Ok(hit))
}

fn short_list(v: &[String]) -> String {
    const N: usize = 5;
    if v.len() <= N {
        v.join(", ")
    } else {
        format!("{} ほか {} 件", v[..N].join(", "), v.len() - N)
    }
}

/// 見回りの結果を Task Board に書く。
/// - 消したものは、Epic のやり取りに記録し、まとめて Main session に知らせる（ブランチの名前と先頭のコミット・戻し方）
/// - 消せなかったものは、理由を付けて Main session に知らせる（同じ理由では 1 度だけ）
pub fn record(board: &Board, out: &Outcome) {
    for r in &out.removed {
        if let Some(id) = r.epic_id {
            let _ = board.add_message(&ccc_msg(
                Some(id),
                MessageKind::System,
                format!(
                    "取り込みが済んだので、ブランチ {}（先頭 {}）{}を自動で片付けました。開き直し・やり直しはできなくなりました。",
                    r.branch,
                    r.head,
                    if r.worktree.is_some() { "と worktree " } else { "" }
                ),
            ));
        }
    }
    if !out.removed.is_empty() {
        let mut body = format!(
            "取り込みが済んだ Epic のブランチ{}を {} 件、自動で片付けました（自分のアカウントの印が付いたものだけ）。間違って消したときは、本体のリポジトリで `git branch <ブランチ> <先頭のコミット>` で戻せます（git が使われていないコミットを消すまで。目安は 2 週間）。\n",
            if out.removed.iter().any(|r| r.worktree.is_some()) {
                "と worktree "
            } else {
                ""
            },
            out.removed.len()
        );
        for r in &out.removed {
            let who = match r.epic_id {
                Some(id) => format!("Epic #{id}「{}」", r.title),
                None => "Task Board に無い Epic".into(),
            };
            body.push_str(&format!("- {who} {} {}（{}）", r.branch, r.head, r.repo));
            if let Some(w) = &r.worktree {
                body.push_str(&format!(" worktree {w}"));
            }
            if !r.cleaned.is_empty() {
                body.push_str(&format!(
                    "。残っていた「片付けで消してよいもの」も消しました: {}",
                    short_list(&r.cleaned)
                ));
            }
            body.push('\n');
        }
        let _ = board.add_message(&ccc_msg(None, MessageKind::Report, body).notify(true));
    }
    for k in &out.kept {
        let who = k
            .epic_id
            .map(|id| format!("Epic #{id} の"))
            .unwrap_or_default();
        let _ = board.add_message(
            &ccc_msg(
                k.epic_id,
                MessageKind::System,
                format!(
                    "{who}ブランチ {} は変更スタックの上では片付いています（Change が取り込み済み・取り下げ、または Change がありません）が、消すと失われるものがあるので自動では片付けません: {}（リポジトリ {}）。人間に中身を確かめてもらい、要らなければ片付けてください（worktree は worktree_cleanup で消せます）。",
                    k.branch, k.reason, k.repo
                ),
            )
            .notify(true),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stack;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    struct Fx {
        _t: tempfile::TempDir,
        repo: PathBuf,
        board: Board,
        paths: Paths,
        project: Project,
    }

    /// 片付けの猶予を過ぎた時刻。
    fn later() -> i64 {
        now_ms() + GRACE_MS + 60_000
    }

    /// テスト用のリポジトリ（target/・data/・.env は ignore）と Project
    /// （共有するディレクトリ data・複製するファイル .env・片付けで消してよいもの target/）。
    fn setup() -> Fx {
        let t = tempfile::tempdir().unwrap();
        let tmp = t.path().canonicalize().unwrap();
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join("data")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\ndata/\n.env\n").unwrap();
        std::fs::write(repo.join(".env"), "X=1\n").unwrap();
        std::fs::write(repo.join("data/keep.csv"), "k\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        let board = Board::open_in_memory().unwrap();
        let project = board
            .create_project(&NewProject {
                name: "web".into(),
                host: None,
                dir: repo.display().to_string(),
                shared: vec!["data".into()],
                copied: vec![".env".into()],
                cleanup: vec!["target/".into()],
                instructions: String::new(),
            })
            .unwrap();
        let paths = Paths {
            dir: tmp.join("acct"),
        };
        Fx {
            _t: t,
            repo,
            board,
            paths,
            project,
        }
    }

    impl Fx {
        /// Epic を作って worktree を用意し、`edit` で手を入れる（状態は待機のまま）。
        fn start(&self, title: &str, edit: impl FnOnce(&Path)) -> Epic {
            let e = self
                .board
                .create_epic(&NewEpic {
                    cwd: self.repo.display().to_string(),
                    project_id: Some(self.project.id),
                    ..NewEpic::new(title, "g")
                })
                .unwrap();
            stack::assign_worktree(&self.board, &self.paths, &e, Some(&self.project)).unwrap();
            let e = self.board.get_epic(e.id).unwrap();
            edit(Path::new(e.workdir.as_deref().unwrap()));
            e
        }

        /// 完了させて Change を積み、worktree を後始末する（ccc2 が Epic を閉じたときと同じ）。
        fn done(&self, title: &str, edit: impl FnOnce(&Path)) -> (Epic, Change) {
            let e = self.start(title, edit);
            self.board.set_epic_state(e.id, EpicState::Done).unwrap();
            let e = self.board.get_epic(e.id).unwrap();
            stack::register_change(&self.board, &e).unwrap();
            self.board.set_change_registered(e.id, true).unwrap();
            stack::finish_worktree(&e, &self.project.cleanup, false).unwrap();
            self.board.set_worktree_done(e.id, true).unwrap();
            let c = self.board.list_changes().unwrap().last().unwrap().clone();
            (self.board.get_epic(e.id).unwrap(), c)
        }

        fn bundle(&self, c: &Change, mode: BundleMode) -> Bundle {
            self.board
                .propose_bundle(&NewBundle {
                    repo: c.repo.clone(),
                    title: "取り込み".into(),
                    note: String::new(),
                    change_ids: vec![c.id],
                    mode,
                    auto: false,
                    created_by: "main".into(),
                })
                .unwrap()
        }

        fn merge(&self, c: &Change) {
            let b = self.bundle(c, BundleMode::Merge);
            stack::merge_bundle(&self.board, &b).unwrap();
            self.board
                .set_bundle_state(b.id, BundleState::Merged, Some("main"), None)
                .unwrap();
        }

        fn patrol_at(&self, now: i64) -> Outcome {
            let out = patrol(&self.board, &self.paths, &HashSet::new(), now);
            record(&self.board, &out);
            out
        }

        fn has_branch(&self, b: &str) -> bool {
            Repo {
                root: self.repo.clone(),
            }
            .try_rev(&format!("refs/heads/{b}"))
            .is_some()
        }

        fn branch(&self, e: &Epic) -> String {
            e.branch.clone().unwrap()
        }

        fn worktree(&self, e: &Epic) -> PathBuf {
            self.paths.worktree_for(&self.repo, e.id)
        }
    }

    /// 取り込み済みの Change の Epic は、猶予の後にブランチが消え、名前と先頭のコミットが Main session に届く。
    /// 消した後は、開き直し・やり直しを理由付きで断る。
    #[test]
    fn merged_epic_branch_is_removed_after_the_grace_period() {
        let f = setup();
        let (e, c) = f.done("追記", |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap()
        });
        f.merge(&c);
        let head = git(&f.repo, &["rev-parse", &f.branch(&e)]);
        // 猶予の間は消さない（開き直せる）
        assert!(f.patrol_at(now_ms()).removed.is_empty());
        assert!(f.has_branch(&f.branch(&e)));
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        assert_eq!(out.removed[0].head, head);
        assert!(!f.has_branch(&f.branch(&e)));
        // ccc2 の積み直しで祖先にはならない（祖先関係ではなく変更スタックの状態で消した）
        assert_ne!(
            git(&f.repo, &["merge-base", "main", &head]),
            head,
            "Epic のブランチは main の祖先ではない"
        );
        let e2 = f.board.get_epic(e.id).unwrap();
        assert_eq!(e2.branch_removed.as_deref(), Some(head.as_str()));
        // Main session に、名前と先頭のコミットと戻し方が知らされる
        let msg = f
            .board
            .recent_messages(100)
            .unwrap()
            .into_iter()
            .find(|m| m.kind == MessageKind::Report && m.body.contains("自動で片付けました"))
            .unwrap();
        assert!(msg.notify_main != 0);
        assert!(
            msg.body.contains(&f.branch(&e)) && msg.body.contains(&head),
            "{}",
            msg.body
        );
        assert!(msg.body.contains("git branch"), "{}", msg.body);
        // 消した後は、開き直し・やり直しを断る
        let err = f.board.reopen_epic(e.id).unwrap_err().to_string();
        assert!(
            err.contains("自動で片付けた") && err.contains(&head),
            "{err}"
        );
        // もう一度見回っても何もしない
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty() && out.kept.is_empty());
    }

    /// 人間が PR を squash でマージしても、変更スタックの状態で消せる（同じ内容のコミットは基準のブランチに無い）。
    #[test]
    fn squash_merged_pr_is_removed_by_the_stack_state() {
        let f = setup();
        let (e, c) = f.done("二つのコミット", |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap();
            git(wd, &["commit", "-q", "-am", "途中"]);
            std::fs::write(wd.join("b.txt"), "b\n").unwrap();
        });
        let b = f.bundle(&c, BundleMode::Pr);
        let pr = stack::build_bundle(&f.board, &b).unwrap();
        f.board
            .set_bundle_state(b.id, BundleState::Created, Some(&pr), None)
            .unwrap();
        // PR を作っただけ（まだ取り込まれていない）なら消さない
        assert!(f.patrol_at(later()).removed.is_empty());
        assert!(f.has_branch(&f.branch(&e)));
        // 人間が squash でマージし、さらに署名の付け直しなどで履歴を書き換える
        git(&f.repo, &["merge", "-q", "--squash", &pr]);
        git(&f.repo, &["commit", "-q", "-m", "squash"]);
        git(
            &f.repo,
            &["commit", "-q", "--amend", "-m", "squash（書き換え）"],
        );
        stack::refresh_merged_bundles(&f.board).unwrap();
        stack::refresh_merged(&f.board).unwrap();
        assert_eq!(f.board.get_change(c.id).unwrap().state, ChangeState::Merged);
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        assert!(!f.has_branch(&f.branch(&e)));
    }

    /// 取り込み済みでない Change（積み上げ中・提案中の Bundle）の Epic は消さない。知らせもしない。
    #[test]
    fn epic_with_open_change_is_kept() {
        let f = setup();
        let (e, c) = f.done("まだ", |wd| {
            std::fs::write(wd.join("a.txt"), "x\n").unwrap()
        });
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty() && out.kept.is_empty());
        f.bundle(&c, BundleMode::Merge);
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty() && out.kept.is_empty());
        assert!(f.has_branch(&f.branch(&e)));
    }

    /// 取り下げた Change の Epic は、Bundle が終わっていれば消せる。提案中の Bundle に入っている間は消さない。
    #[test]
    fn dropped_change_epic_is_removed() {
        let f = setup();
        let (e, c) = f.done("要らない", |wd| {
            std::fs::write(wd.join("a.txt"), "x\n").unwrap()
        });
        f.board.drop_change(c.id, "要らなくなった", "main").unwrap();
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        assert!(!f.has_branch(&f.branch(&e)));
    }

    /// 中止した Epic の worktree にコミットされていない変更があれば、ブランチも worktree も消さず、理由を 1 度だけ知らせる。
    #[test]
    fn uncommitted_changes_keep_the_branch_and_worktree() {
        let f = setup();
        let e = f.start("途中で中止", |wd| {
            std::fs::write(wd.join("a.txt"), "書きかけ\n").unwrap();
        });
        f.board.set_epic_state(e.id, EpicState::Cancelled).unwrap();
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty());
        assert_eq!(out.kept.len(), 1, "{:?}", out);
        assert!(
            out.kept[0].reason.contains("コミットされていない変更"),
            "{:?}",
            out.kept
        );
        assert!(f.has_branch(&f.branch(&e)));
        assert!(f.worktree(&e).join("a.txt").exists());
        // 同じ理由では知らせ直さない
        assert!(f.patrol_at(later()).kept.is_empty());
        let notices = f
            .board
            .recent_messages(100)
            .unwrap()
            .into_iter()
            .filter(|m| m.body.contains("自動では片付けません"))
            .count();
        assert_eq!(notices, 1);
        // 「片付けで消してよいもの」に当たらない ignore されたファイルも消さない
        let e2 = f.start("生成物", |wd| {
            std::fs::create_dir_all(wd.join("out")).unwrap();
            std::fs::write(wd.join("out/result.bin"), "r").unwrap();
            std::fs::write(wd.join(".gitignore"), "target/\ndata/\n.env\nout/\n").unwrap();
            git(wd, &["commit", "-q", "-am", "ignore out"]);
        });
        f.board.set_epic_state(e2.id, EpicState::Cancelled).unwrap();
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty(), "{:?}", out);
        assert!(f.worktree(&e2).join("out/result.bin").exists());
    }

    /// 共有するディレクトリへのシンボリックリンクと複製した .env は、worktree ごと消してよい。リンク先は残る。
    /// 「片付けで消してよいもの」（target/）も一緒に消える。
    #[test]
    fn shared_link_is_removed_but_its_target_stays() {
        let f = setup();
        let e = f.start("何もしないで中止", |wd| {
            assert!(
                wd.join("data")
                    .symlink_metadata()
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert!(wd.join(".env").exists());
            std::fs::create_dir_all(wd.join("target/debug")).unwrap();
            std::fs::write(wd.join("target/debug/app"), "bin").unwrap();
            // リンク先に出した生成物
            std::fs::write(wd.join("data/out.csv"), "o\n").unwrap();
        });
        f.board.set_epic_state(e.id, EpicState::Cancelled).unwrap();
        let wt = f.worktree(&e);
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        assert_eq!(
            out.removed[0].worktree.as_deref(),
            Some(wt.to_str().unwrap())
        );
        assert!(
            out.removed[0]
                .cleaned
                .iter()
                .any(|c| c.starts_with("target"))
        );
        assert!(!wt.exists(), "worktree は消えた");
        assert!(!f.has_branch(&f.branch(&e)));
        // リンク先（本来の場所）は残る
        assert_eq!(
            std::fs::read_to_string(f.repo.join("data/keep.csv")).unwrap(),
            "k\n"
        );
        assert_eq!(
            std::fs::read_to_string(f.repo.join("data/out.csv")).unwrap(),
            "o\n"
        );
        assert!(f.repo.join(".env").exists(), "元の .env は残る");
        // 消した後はやり直せない
        let err = f
            .board
            .retry_epic_by(e.id, "main", "")
            .unwrap_err()
            .to_string();
        assert!(err.contains("自動で片付けた"), "{err}");
    }

    /// ほかのアカウントの印のブランチには触れない（中身が取り込み済みでも、Change が無くても）。
    #[test]
    fn other_accounts_branches_are_never_touched() {
        let f = setup();
        let (e, c) = f.done("取り込み済み", |wd| {
            std::fs::write(wd.join("a.txt"), "2\n").unwrap()
        });
        f.merge(&c);
        let mine = f.board.board_id().unwrap();
        let other = format!("ccc/{}x/epic-{}", mine, e.id);
        let other2 = "ccc/zzzzzz/epic-1".to_string();
        git(&f.repo, &["branch", &other, &f.branch(&e)]);
        git(&f.repo, &["branch", &other2, "main"]);
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1);
        assert_eq!(out.removed[0].branch, f.branch(&e));
        assert!(f.has_branch(&other) && f.has_branch(&other2));
    }

    /// Change の無い Epic: 基準のブランチにもほかのブランチにも無いコミットがあれば消さない。無ければ消す。
    #[test]
    fn epic_without_change_is_removed_only_without_unique_commits() {
        let f = setup();
        let e = f.start("コミットして中止", |wd| {
            std::fs::write(wd.join("a.txt"), "c\n").unwrap();
            git(wd, &["commit", "-q", "-am", "途中の成果"]);
        });
        f.board.set_epic_state(e.id, EpicState::Cancelled).unwrap();
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty());
        assert!(out.kept[0].reason.contains("途中の成果"), "{:?}", out.kept);
        // 同じ内容が基準のブランチに入れば（cherry-pick など）、消してよい
        let head = git(&f.repo, &["rev-parse", &f.branch(&e)]);
        git(&f.repo, &["cherry-pick", &head]);
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        // コミットの無い Epic（失敗）も消す
        let e2 = f.start("何もせず失敗", |_| {});
        f.board.set_epic_state(e2.id, EpicState::Failed).unwrap();
        assert_eq!(f.patrol_at(later()).removed.len(), 1);
    }

    /// 区切りの Change が取り込まれても、その後の Change に入っていないコミットがあれば消さない。
    #[test]
    fn commits_after_the_last_change_keep_the_branch() {
        let f = setup();
        let e = f.start("区切りの後に失敗", |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap();
        });
        stack::checkpoint_change(&f.board, &e, "前半").unwrap();
        let c = f.board.list_changes().unwrap()[0].clone();
        f.merge(&c);
        let wd = f.worktree(&e);
        std::fs::write(wd.join("b.txt"), "後半\n").unwrap();
        git(&wd, &["add", "-A"]);
        git(&wd, &["commit", "-q", "-m", "後半の成果"]);
        f.board.set_epic_state(e.id, EpicState::Failed).unwrap();
        let out = f.patrol_at(later());
        assert!(out.removed.is_empty());
        assert!(
            out.kept[0].reason.contains("Change に入っていないコミット")
                && out.kept[0].reason.contains("後半の成果"),
            "{:?}",
            out.kept
        );
    }

    /// 設定で切った Project・動いているエージェント・この Epic を base にした終わっていない Epic があれば、消さない。
    #[test]
    fn setting_live_agent_and_dependents_stop_the_cleanup() {
        let f = setup();
        let (e, c) = f.done("取り込み済み", |wd| {
            std::fs::write(wd.join("a.txt"), "2\n").unwrap()
        });
        f.merge(&c);
        f.board
            .set_project_auto_cleanup_off(f.project.id, true)
            .unwrap();
        assert!(f.patrol_at(later()).removed.is_empty());
        f.board
            .set_project_auto_cleanup_off(f.project.id, false)
            .unwrap();
        let live: HashSet<String> = [e.agent_name()].into_iter().collect();
        assert!(
            patrol(&f.board, &f.paths, &live, later())
                .removed
                .is_empty()
        );
        let child = f
            .board
            .create_epic(&NewEpic {
                cwd: f.repo.display().to_string(),
                project_id: Some(f.project.id),
                base: Some(format!("epic:{}", e.id)),
                ..NewEpic::new("続き", "g")
            })
            .unwrap();
        assert!(f.patrol_at(later()).removed.is_empty());
        assert!(f.has_branch(&f.branch(&e)));
        f.board
            .set_epic_state(child.id, EpicState::Cancelled)
            .unwrap();
        assert_eq!(f.patrol_at(later()).removed.len(), 1);
    }

    /// 前から溜まっている、Task Board に Epic が無いブランチ: ほかに無いコミットを持たないものだけ消す。
    #[test]
    fn old_orphan_branches_are_cleaned_by_the_patrol() {
        let f = setup();
        let id = f.board.board_id().unwrap();
        let empty = format!("ccc/{id}/epic-900");
        let unique = format!("ccc/{id}/epic-901");
        git(&f.repo, &["branch", &empty, "main"]);
        git(&f.repo, &["checkout", "-q", "-b", &unique]);
        std::fs::write(f.repo.join("u.txt"), "u\n").unwrap();
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-q", "-m", "ここにしか無い"]);
        git(&f.repo, &["checkout", "-q", "main"]);
        // 新しいうちは消さない
        assert!(f.patrol_at(now_ms()).removed.is_empty());
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
        assert_eq!(out.removed[0].branch, empty);
        assert!(f.has_branch(&unique));
        assert!(
            out.kept[0].reason.contains("ここにしか無い"),
            "{:?}",
            out.kept
        );
    }

    /// 判定は Epic ごとの基準のブランチで行う（本体が別のブランチを開いていても）。
    #[test]
    fn judged_on_the_epics_own_base_branch() {
        let f = setup();
        git(&f.repo, &["branch", "feat/x"]);
        let e = f
            .board
            .create_epic(&NewEpic {
                cwd: f.repo.display().to_string(),
                project_id: Some(f.project.id),
                base_branch: Some("feat/x".into()),
                ..NewEpic::new("feat/x の上で", "g")
            })
            .unwrap();
        stack::assign_worktree(&f.board, &f.paths, &e, Some(&f.project)).unwrap();
        let e = f.board.get_epic(e.id).unwrap();
        let wd = PathBuf::from(e.workdir.clone().unwrap());
        std::fs::write(wd.join("x.txt"), "x\n").unwrap();
        git(&wd, &["add", "x.txt"]);
        git(&wd, &["commit", "-q", "-m", "feat/x に入れる"]);
        f.board.set_epic_state(e.id, EpicState::Cancelled).unwrap();
        // feat/x に同じ内容が入る（main には無い）
        let head = git(&f.repo, &["rev-parse", &f.branch(&e)]);
        git(&f.repo, &["checkout", "-q", "feat/x"]);
        git(&f.repo, &["cherry-pick", &head]);
        git(&f.repo, &["checkout", "-q", "main"]);
        let out = f.patrol_at(later());
        assert_eq!(out.removed.len(), 1, "{:?}", out);
    }
}
