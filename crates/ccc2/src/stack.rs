//! Task Board と変更スタック（ccc2-stack）をつなぐ。
//!
//! リポジトリごとに「基準のブランチ」を持つ（`meta` の `stack.base:<repo>`）。
//! 最初に Change を積んだときの、本体リポジトリの現在のブランチを使う。

use crate::config::Paths;
use ccc2_board::*;
use ccc2_stack::{Repo, StackItem, Worktree};
use std::path::{Path, PathBuf};

fn base_key(repo: &str) -> String {
    format!("stack.base:{repo}")
}

/// リポジトリの基準のブランチ（無ければ今のブランチを記録する）。
pub fn base_of(board: &Board, repo: &Repo) -> Result<String, String> {
    let root = repo.root.display().to_string();
    if let Some(b) = board
        .get_meta(&base_key(&root))
        .map_err(|e| e.to_string())?
    {
        return Ok(b);
    }
    let b = repo.current_branch().unwrap_or_else(|| "HEAD".into());
    board
        .set_meta(&base_key(&root), &b)
        .map_err(|e| e.to_string())?;
    Ok(b)
}

pub fn prepare_worktree(board: &Board, paths: &Paths, task: &Task) -> Result<Worktree, String> {
    let repo = Repo::discover(Path::new(&task.cwd)).map_err(|e| e.to_string())?;
    let main = Repo {
        root: repo.main_root().map_err(|e| e.to_string())?,
    };
    let base = match task.base.as_deref() {
        None | Some("") => "HEAD".to_string(),
        Some(b) if b.starts_with("task:") => {
            let id: i64 = b[5..]
                .parse()
                .map_err(|_| format!("base の指定が不正です: {b}"))?;
            let t = board.get_task(id).map_err(|e| e.to_string())?;
            t.branch
                .ok_or_else(|| format!("タスク #{id} には worktree のブランチがありません"))?
        }
        Some(b) => b.to_string(),
    };
    // 基準のブランチを先に決めておく（最初のタスクを作った時点のブランチ）
    base_of(board, &main)?;
    let path = paths.worktree_for(&main.root, task.id);
    let start = if base == "HEAD" {
        repo_head(&repo)
    } else {
        base
    };
    main.create_worktree(&path, &task_branch(board, task.id)?, &start)
        .map_err(|e| e.to_string())
}

pub fn task_branch(board: &Board, task_id: i64) -> Result<String, String> {
    Ok(format!(
        "ccc/{}/task-{task_id}",
        board.board_id().map_err(|e| e.to_string())?
    ))
}

pub fn integration_ref(board: &Board) -> String {
    ccc2_stack::integration_ref(&board.board_id().unwrap_or_else(|_| "board".into()))
}

fn repo_head(repo: &Repo) -> String {
    repo.rev("HEAD").unwrap_or_else(|_| "HEAD".into())
}

pub fn change_id_for(task: &Task) -> String {
    format!(
        "{:016x}",
        crate::config::fnv(format!("{}:{}:{}", task.id, task.cwd, task.created_at).as_bytes())
    )
}

/// 完了したタスクの成果を Change として積む。積んだらその説明を返す。
pub fn register_change(board: &Board, task: &Task) -> Result<Option<String>, String> {
    let (Some(workdir), Some(branch), Some(base_rev)) =
        (&task.workdir, &task.branch, &task.base_rev)
    else {
        return Ok(None);
    };
    let cid = change_id_for(task);
    let wt = Repo::discover(Path::new(workdir)).map_err(|e| e.to_string())?;
    let msg = format!(
        "ccc2: タスク #{} {}\n\n{}: {cid}\n",
        task.id,
        task.title,
        ccc2_stack::TRAILER
    );
    wt.commit_all(&msg).map_err(|e| e.to_string())?;
    let main = Repo {
        root: wt.main_root().map_err(|e| e.to_string())?,
    };
    let commits = main.commits(base_rev, branch).map_err(|e| e.to_string())?;
    if commits.is_empty() {
        board
            .add_message(&NewMessage {
                task_id: Some(task.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body: "変更はありませんでした（Change は作りません）。".into(),
                reference: None,
                notify_main: false,
            })
            .map_err(|e| e.to_string())?;
        return Ok(None);
    }
    let head = main.rev(branch).map_err(|e| e.to_string())?;
    let c = board
        .add_change(&NewChange {
            task_id: Some(task.id),
            repo: main.root.display().to_string(),
            branch: branch.clone(),
            base_rev: base_rev.clone(),
            head_rev: head,
            change_id: cid,
            title: task.title.clone(),
        })
        .map_err(|e| e.to_string())?;
    let text = format!(
        "タスク #{} の成果を Change #{}（{} コミット）として変更スタックに積みました",
        task.id,
        c.id,
        commits.len()
    );
    board
        .add_message(&NewMessage {
            task_id: Some(task.id),
            kind: MessageKind::System,
            author: "ccc".into(),
            body: text.clone(),
            reference: Some(format!("change:{}", c.id)),
            notify_main: false,
        })
        .map_err(|e| e.to_string())?;
    Ok(Some(text))
}

fn items(changes: &[&Change]) -> Vec<StackItem> {
    changes
        .iter()
        .map(|c| StackItem {
            id: c.id,
            change_id: c.change_id.clone(),
            title: c.title.clone(),
            base_rev: c.base_rev.clone(),
            head_rev: c.head_rev.clone(),
        })
        .collect()
}

pub fn rebuild_for_task(board: &Board, task: &Task) -> Result<(), String> {
    let Some(wd) = &task.workdir else {
        return Ok(());
    };
    let wt = Repo::discover(Path::new(wd)).map_err(|e| e.to_string())?;
    rebuild_repo(board, &wt.main_root().map_err(|e| e.to_string())?)
}

/// リポジトリの統合ツリーを作り直し、衝突の有無を Change に記録する。
pub fn rebuild_repo(board: &Board, root: &Path) -> Result<(), String> {
    let repo = Repo {
        root: root.to_path_buf(),
    };
    let root_s = root.display().to_string();
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let active: Vec<&Change> = all
        .iter()
        .filter(|c| {
            c.repo == root_s && matches!(c.state, ChangeState::Stacked | ChangeState::Bundled)
        })
        .collect();
    let base = base_of(board, &repo)?;
    let integ = repo
        .build_integration(&base, &items(&active), &integration_ref(board))
        .map_err(|e| e.to_string())?;
    for (id, res) in integ.results {
        let before = all
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.conflict.clone());
        let now = res.err().map(|files| files.join(", "));
        if before != now {
            board
                .set_change_conflict(id, now.as_deref())
                .map_err(|e| e.to_string())?;
            if let Some(files) = now {
                let c = board.get_change(id).map_err(|e| e.to_string())?;
                board
                    .add_message(&NewMessage {
                        task_id: c.task_id,
                        kind: MessageKind::Decision,
                        author: "ccc".into(),
                        body: format!(
                            "Change #{}「{}」は、先に積まれた変更と衝突するため統合ツリーに入れられませんでした（{files}）。解消するタスクを作ってください。",
                            c.id, c.title
                        ),
                        reference: Some(format!("change:{id}")),
                        notify_main: true,
                    })
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Bundle の PR 用ブランチを作る。
pub fn build_bundle(board: &Board, b: &Bundle) -> Result<String, String> {
    let repo = Repo {
        root: PathBuf::from(&b.repo),
    };
    let base = base_of(board, &repo)?;
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let mut chosen: Vec<&Change> = Vec::new();
    for id in &b.change_ids {
        let c = all
            .iter()
            .find(|c| c.id == *id)
            .ok_or_else(|| format!("Change #{id} がありません"))?;
        if c.state == ChangeState::Merged {
            continue;
        }
        chosen.push(c);
    }
    // 積んだ順に並べる
    chosen.sort_by_key(|c| c.id);
    let branch = format!(
        "ccc/{}/pr-{}",
        board.board_id().map_err(|e| e.to_string())?,
        b.id
    );
    repo.build_bundle_branch(&base, &branch, &items(&chosen))
        .map_err(|e| e.to_string())?;
    for c in chosen {
        board
            .set_change_state(c.id, ChangeState::Bundled, c.conflict.as_deref())
            .map_err(|e| e.to_string())?;
    }
    Ok(branch)
}

/// 取り込み済みになった Change を外す。外したものの説明を返す。
pub fn refresh_merged(board: &Board) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let mut touched: Vec<String> = Vec::new();
    for c in all
        .iter()
        .filter(|c| matches!(c.state, ChangeState::Stacked | ChangeState::Bundled))
    {
        let repo = Repo {
            root: PathBuf::from(&c.repo),
        };
        if !repo.root.is_dir() {
            continue;
        }
        let base = base_of(board, &repo)?;
        let item = &items(&[c])[0];
        if repo.is_merged_into(&base, item).unwrap_or(false) {
            board
                .set_change_state(c.id, ChangeState::Merged, None)
                .map_err(|e| e.to_string())?;
            let text = format!(
                "Change #{}「{}」は {base} に取り込まれました",
                c.id, c.title
            );
            board
                .add_message(&NewMessage {
                    task_id: c.task_id,
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: text.clone(),
                    reference: Some(format!("change:{}", c.id)),
                    notify_main: false,
                })
                .map_err(|e| e.to_string())?;
            out.push(text);
            if !touched.contains(&c.repo) {
                touched.push(c.repo.clone());
            }
        }
    }
    for r in touched {
        rebuild_repo(board, Path::new(&r))?;
    }
    Ok(out)
}

/// 画面に出すための、リポジトリごとのまとめ。
pub struct RepoStack {
    pub repo: String,
    pub base: String,
    pub changes: Vec<Change>,
    pub bundles: Vec<Bundle>,
}

pub fn overview(board: &Board) -> Vec<RepoStack> {
    let changes = board.list_changes().unwrap_or_default();
    let bundles = board.list_bundles().unwrap_or_default();
    let mut repos: Vec<String> = changes.iter().map(|c| c.repo.clone()).collect();
    repos.extend(bundles.iter().map(|b| b.repo.clone()));
    repos.sort();
    repos.dedup();
    repos
        .into_iter()
        .map(|r| RepoStack {
            base: board
                .get_meta(&base_key(&r))
                .ok()
                .flatten()
                .unwrap_or_else(|| "?".into()),
            changes: changes.iter().filter(|c| c.repo == r).cloned().collect(),
            bundles: bundles.iter().filter(|b| b.repo == r).cloned().collect(),
            repo: r,
        })
        .collect()
}

pub fn change_diff_stat(c: &Change) -> String {
    let repo = Repo {
        root: PathBuf::from(&c.repo),
    };
    repo.diff_stat(&c.base_rev, &c.head_rev)
        .unwrap_or_else(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn task_lifecycle_through_stack() {
        let tmp = std::env::temp_dir().join(format!("ccc2-app-stack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo_dir = tmp.join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        git(&repo_dir, &["init", "-q", "-b", "main"]);
        std::fs::write(repo_dir.join("a.txt"), "1\n").unwrap();
        git(&repo_dir, &["add", "-A"]);
        git(&repo_dir, &["commit", "-q", "-m", "base"]);

        let board = Board::open_in_memory().unwrap();
        let paths = Paths {
            dir: tmp.join("acct"),
        };
        let t = board
            .create_task(&NewTask {
                title: "追記".into(),
                goal: "g".into(),
                machine: None,
                cwd: repo_dir.display().to_string(),
                worktree: true,
                base: None,
                depends_on: vec![],
                permission_mode: None,
                created_by: "main".into(),
                project_id: None,
            })
            .unwrap();
        let wt = prepare_worktree(&board, &paths, &t).unwrap();
        board
            .set_task_workdir(
                t.id,
                &wt.path.display().to_string(),
                Some(&wt.branch),
                Some(&wt.base_rev),
            )
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "1\n2\n").unwrap();
        board.set_task_state(t.id, TaskState::Done).unwrap();
        let t = board.get_task(t.id).unwrap();
        assert!(register_change(&board, &t).unwrap().is_some());
        rebuild_for_task(&board, &t).unwrap();
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert!(changes[0].conflict.is_none());
        let ov = overview(&board);
        assert_eq!(ov[0].base, "main");

        let b = board
            .propose_bundle(&NewBundle {
                repo: changes[0].repo.clone(),
                title: "PR".into(),
                note: String::new(),
                change_ids: vec![changes[0].id],
                auto: false,
                created_by: "main".into(),
            })
            .unwrap();
        let branch = build_bundle(&board, &b).unwrap();
        assert_eq!(
            branch,
            format!("ccc/{}/pr-{}", board.board_id().unwrap(), b.id)
        );
        // PR が取り込まれたことにする
        git(&repo_dir, &["merge", "-q", "--ff-only", &branch]);
        let msgs = refresh_merged(&board).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(board.list_changes().unwrap()[0].state, ChangeState::Merged);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
