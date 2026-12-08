//! Task Board と git の操作（ccc2-stack）をつなぐ（Epic の worktree・成果の記録・自動のマージ）。
//!
//! Epic ごとに「当て先」（基準のブランチ。フィーチャーブランチか幹。`epics.base_branch`。Change も積んだ Epic のものを持つ）を持つ。
//! 当て先は worktree の分岐元であり、閉じた Epic の成果を自動でマージする先でもある（specs/ccc2/feature-branches.md）。
//! - Main session が epic_create のたびに指定する。指定が無ければ、Epic を作ったときの本体の今のブランチ（ccc2 が作られた直後に決めて覚える）
//! - 人間が指定したら、そのブランチ（epic_create の `feature`）
//! - `base=epic:<番号>` なら、その Epic の当て先を受け継ぐ
//! - 前からある Epic・Change は、前のリポジトリごとの基準のブランチ（`meta` の `stack.base:<repo>`）を受け継ぐ

use crate::config::Paths;
use crate::msg::{CccMsg, ccc_msg};
use ccc2_board::*;
use ccc2_stack::{Repo, StackItem};
use std::path::{Path, PathBuf};

/// 前の版の、リポジトリごとの基準のブランチ（前からある Epic・Change が受け継ぐ）。
fn legacy_base_key(repo: &str) -> String {
    format!("stack.base:{repo}")
}

/// 基準のブランチが無いことを知らせた印（リポジトリ・基準のブランチごと。あれば知らせない）。
fn missing_key(repo: &str, base: &str) -> String {
    format!("stack.base_missing:{repo}#{base}")
}

/// 前の版の、リポジトリの基準のブランチ。
fn legacy_base(board: &Board, repo: &str) -> Option<String> {
    board
        .get_meta(&legacy_base_key(repo))
        .ok()
        .flatten()
        .filter(|b| !b.is_empty())
}

/// ブランチ（`refs/heads/<b>`）があるか。
fn branch_exists(repo: &Repo, b: &str) -> bool {
    repo.try_rev(&format!("refs/heads/{b}")).is_some()
}

/// Epic の基準のブランチ。まだ決めていなければ決めて覚える（Epic を作った直後に ccc2 が呼ぶ）。
/// - 人間が指定した（作ったときに `base_branch` がある）ならそれ
/// - 競合の解消の Epic は、元の Change の基準のブランチ
/// - `epic:<番号>` は、その Epic の基準のブランチ
/// - `base` にブランチの名前が書いてあれば、そのブランチ
/// - それ以外は、本体の今のブランチ（ブランチを開いていなければ `HEAD`）
/// - 前からある Epic（`Some("")`）は、前のリポジトリごとの基準のブランチを受け継ぐ
pub fn epic_base_branch(board: &Board, epic: &Epic) -> Result<String, String> {
    if let Some(b) = epic.known_base_branch() {
        return Ok(b.to_string());
    }
    let cwd = canonical(Path::new(&epic.cwd));
    let repo = Repo::discover(&cwd).map_err(|e| e.to_string())?;
    let main = Repo {
        root: repo.main_root().map_err(|e| e.to_string())?,
    };
    let current = || repo.current_branch().unwrap_or_else(|| "HEAD".into());
    let legacy = epic.base_branch.as_deref() == Some("");
    let b = if let Some(c) = resolves_change(epic).and_then(|id| board.get_change(id).ok()) {
        change_base(board, &c)
    } else if let Some(parent) = epic
        .base
        .as_deref()
        .and_then(|b| b.strip_prefix("epic:"))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| *n != epic.id)
    {
        let p = board.get_epic(parent).map_err(|e| e.to_string())?;
        epic_base_branch(board, &p)?
    } else if legacy {
        legacy_base(board, &main.root.display().to_string()).unwrap_or_else(current)
    } else if let Some(b) = epic
        .base
        .as_deref()
        .filter(|b| !b.is_empty() && branch_exists(&main, b))
    {
        b.to_string()
    } else {
        current()
    };
    board
        .set_epic_base_branch(epic.id, &b)
        .map_err(|e| e.to_string())?;
    Ok(b)
}

/// Change の基準のブランチ（前からある Change で分からなければ、前のリポジトリごとのもの。それも無ければ `HEAD`）。
pub fn change_base(board: &Board, c: &Change) -> String {
    if !c.base_branch.is_empty() {
        return c.base_branch.clone();
    }
    legacy_base(board, &c.repo).unwrap_or_else(|| "HEAD".into())
}

/// 基準のブランチが無いときの説明。
pub fn missing_base_text(base: &str, repo: &str) -> String {
    format!(
        "基準のブランチ {base} がリポジトリ {repo} にありません（PR のマージの後に消されたなど）"
    )
}

/// 基準のブランチがあるか確かめる。無ければ、そのことを Main session に 1 度だけ知らせて false を返す
/// （あれば知らせた印を消し、また無くなったら知らせる）。`changes` はその基準のブランチの、まだ片付いていない Change。
pub fn check_base(
    board: &Board,
    repo: &Repo,
    base: &str,
    changes: &[&Change],
) -> Result<bool, String> {
    let root = repo.root.display().to_string();
    let key = missing_key(&root, base);
    if base == "HEAD" || branch_exists(repo, base) {
        if board.get_meta(&key).map_err(|e| e.to_string())?.is_some() {
            board.delete_meta(&key).map_err(|e| e.to_string())?;
        }
        return Ok(true);
    }
    if board.get_meta(&key).map_err(|e| e.to_string())?.is_none() {
        board.set_meta(&key, "1").map_err(|e| e.to_string())?;
        let ids: Vec<String> = changes.iter().map(|c| format!("#{}", c.id)).collect();
        board
            .add_message(
                &ccc_msg(
                    None,
                    MessageKind::Decision,
                    format!(
                        "{}。この当て先の成果 {} はマージできません。ブランチを戻す（本体のリポジトリで git branch {base} <コミット>）か、Change を取り下げて、別の当て先の新しい Epic でやり直してください。",
                        missing_base_text(base, &root),
                        if ids.is_empty() { "-".into() } else { ids.join("・") }
                    ),
                )
                .notify(true),
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(false)
}

/// Epic の作業場所（worktree）を用意した結果。
pub struct Workplace {
    /// エージェントが作業するディレクトリ（worktree の中で、Epic の作業ディレクトリにあたる場所）
    pub workdir: PathBuf,
    pub branch: String,
    pub base_rev: String,
    /// 共有・複製で置いたもの（リポジトリの根からの相対パス。成果のコミットと取り残しの確認から除く）
    pub extras: Vec<String>,
    /// 知らせること（共有できなかったもの・競合の解消の準備の結果など）
    pub notes: Vec<String>,
}

/// 競合の解消の Epic の base（`resolve:<Change の番号>`）。
pub fn resolves_change(epic: &Epic) -> Option<i64> {
    epic.base.as_deref()?.strip_prefix("resolve:")?.parse().ok()
}

/// 載せ替えの衝突を直す Epic の base（`restack:<フィーチャーブランチの番号>`）。
pub fn restack_fix_of(epic: &Epic) -> Option<i64> {
    epic.base.as_deref()?.strip_prefix("restack:")?.parse().ok()
}

/// Epic の worktree を用意する（既にあれば使う。消してあればブランチから作り直す）。
/// - 作業ディレクトリは、Project のディレクトリがリポジトリの中のサブディレクトリなら、worktree の中の同じ場所
/// - Project の「共有するディレクトリ」は本来の場所へのシンボリックリンクを、「複製するファイル」は複製を置く
/// - 競合の解消の Epic は、統合ツリーから始めて、元の Change を合わせる途中まで進める
pub fn prepare_worktree(
    board: &Board,
    paths: &Paths,
    epic: &Epic,
    project: Option<&Project>,
) -> Result<Workplace, String> {
    let cwd = canonical(Path::new(&epic.cwd));
    let repo = Repo::discover(&cwd).map_err(|e| e.to_string())?;
    let main = Repo {
        root: repo.main_root().map_err(|e| e.to_string())?,
    };
    let resolve = resolves_change(epic)
        .map(|id| board.get_change(id).map_err(|e| e.to_string()))
        .transpose()?;
    // 基準のブランチ（分岐元であり、マージ先）
    let base_branch = epic_base_branch(board, epic)?;
    let path = paths.worktree_for(&main.root, epic.id);
    let fresh = !path.join(".git").exists();
    let branch_missing = base_branch != "HEAD" && !branch_exists(&main, &base_branch);
    let own_branch = epic_branch(board, epic.id)?;
    let restack = restack_fix_of(epic);
    // 載せ替えの直しの印（`<分岐の時点> <元の先頭> [<載せ替えの先>]`）。載せ替えの先は、分岐元が GitHub で
    // マージされ、手元の分岐元を進められなかったときに ccc2 が取ってきた分岐元の先頭
    let restack_from = match restack {
        Some(fid) => board
            .get_meta(&format!("features.restack_from:{fid}"))
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        None => String::new(),
    };
    let restack_onto = restack_from
        .split_whitespace()
        .nth(2)
        .filter(|o| main.try_rev(o).is_some())
        .map(str::to_string);
    let base = match epic.base.as_deref() {
        // 載せ替えの直しで、取ってきた分岐元の先頭があればそこから
        _ if restack_onto.is_some() => restack_onto.unwrap_or_default(),
        // 解消の Epic は当て先の今の先頭から（その上で元の Change を合わせる・積む途中にする）
        _ if resolve.is_some() || restack.is_some() => base_branch,
        // 基準のブランチが消されていても、worktree か Epic のブランチが残っていれば、それで続けられる
        // （開き直し・やり直し。分岐元は使わない）
        None | Some("") if branch_missing && (!fresh || branch_exists(&main, &own_branch)) => {
            own_branch.clone()
        }
        None | Some("") if branch_missing => {
            return Err(format!(
                "{}。worktree を作れません（ブランチを戻すか、別のブランチを指定した新しい Epic を作ってください）",
                missing_base_text(&base_branch, &main.root.display().to_string())
            ));
        }
        None | Some("") => base_branch,
        Some(b) if b.starts_with("epic:") => {
            let id: i64 = b[5..]
                .parse()
                .map_err(|_| format!("base の指定が不正です: {b}"))?;
            let t = board.get_epic(id).map_err(|e| e.to_string())?;
            t.branch
                .ok_or_else(|| format!("Epic #{id} には worktree のブランチがありません"))?
        }
        Some(b) => b.to_string(),
    };
    let start = if base == "HEAD" {
        repo_head(&repo)
    } else {
        base
    };
    let wt = main
        .create_worktree(&path, &own_branch, &start)
        .map_err(|e| e.to_string())?;
    let rel_cwd = cwd.strip_prefix(&repo.root).unwrap_or(Path::new(""));
    let mut place = Workplace {
        workdir: if rel_cwd.as_os_str().is_empty() {
            wt.path.clone()
        } else {
            wt.path.join(rel_cwd)
        },
        branch: wt.branch.clone(),
        base_rev: wt.base_rev.clone(),
        extras: vec![],
        notes: vec![],
    };
    if let Some(p) = project {
        place_extras(&repo.root, &wt.path, p, &mut place);
    }
    if let (Some(_), true) = (restack, fresh) {
        let wrepo = Repo {
            root: wt.path.clone(),
        };
        let mut it = restack_from.split_whitespace();
        match (it.next(), it.next()) {
            (Some(fork), Some(head)) => match wrepo.start_cherry_pick(fork, head) {
                Ok(files) if files.is_empty() => place
                    .notes
                    .push("コミットは衝突なく積めました（cherry-pick は終わっています）".into()),
                Ok(files) => place.notes.push(format!(
                    "コミットを積む途中（git cherry-pick の途中）です。衝突しているファイル: {}",
                    files.join(", ")
                )),
                Err(e) => place.notes.push(format!("コミットを積めません: {e}")),
            },
            _ => place.notes.push(
                "載せ替えの元の先頭が分かりません（feature_restack で頼み直してください）".into(),
            ),
        }
    }
    if let (Some(c), true) = (resolve, fresh) {
        let wrepo = Repo {
            root: wt.path.clone(),
        };
        match wrepo.start_merge(&c.head_rev) {
            Ok(files) if files.is_empty() => place.notes.push(format!(
                "Change #{} の変更は衝突なく合わさりました（まだコミットしていません）",
                c.id
            )),
            Ok(files) => place.notes.push(format!(
                "Change #{} の変更を合わせる途中です。衝突しているファイル: {}",
                c.id,
                files.join(", ")
            )),
            Err(e) => place
                .notes
                .push(format!("Change #{} を合わせられません: {e}", c.id)),
        }
    }
    Ok(place)
}

/// worktree を用意して Epic に記録する。成果の起点は最初に作ったときのものを保つ（作り直しても変えない）。
/// 知らせること（共有できなかったものなど）を返す。
pub fn assign_worktree(
    board: &Board,
    paths: &Paths,
    epic: &Epic,
    project: Option<&Project>,
) -> Result<Vec<String>, String> {
    let place = prepare_worktree(board, paths, epic, project)?;
    let base_rev = epic.base_rev.clone().unwrap_or(place.base_rev.clone());
    board
        .set_epic_workdir(
            epic.id,
            &place.workdir.display().to_string(),
            Some(&place.branch),
            Some(&base_rev),
        )
        .map_err(|e| e.to_string())?;
    board
        .set_worktree_extras(epic.id, &place.extras)
        .map_err(|e| e.to_string())?;
    Ok(place.notes)
}

/// 他の人の PR のレビュー用の Epic の worktree を用意して記録する（specs/ccc2/github-pr-review-others.md 3 章）。
/// 取り込んだ PR の先頭で detached HEAD として作り、Epic のブランチは作らない（フィーチャーブランチの木に入れない。
/// ブランチが無いので、閉じても Change を作らず、どこにもマージしない）。成果の起点は差分の起点（merge-base）。
pub fn assign_review_worktree(
    board: &Board,
    paths: &Paths,
    epic: &Epic,
    project: Option<&Project>,
    target: &ccc2_board::PrReviewTarget,
) -> Result<Vec<String>, String> {
    let cwd = canonical(Path::new(&epic.cwd));
    let repo = Repo::discover(&cwd).map_err(|e| e.to_string())?;
    let main = Repo {
        root: repo.main_root().map_err(|e| e.to_string())?,
    };
    let head = ccc2_board::pr_review::pr_ref(target.number, "head");
    if main.try_rev(&head).is_none() {
        return Err(format!(
            "PR #{} の取り込んだ先頭（{head}）がありません",
            target.number
        ));
    }
    let path = paths.worktree_for(&main.root, epic.id);
    main.create_detached_worktree(&path, &head)
        .map_err(|e| e.to_string())?;
    let rel_cwd = cwd.strip_prefix(&repo.root).unwrap_or(Path::new(""));
    let mut place = Workplace {
        workdir: if rel_cwd.as_os_str().is_empty() {
            path.clone()
        } else {
            path.join(rel_cwd)
        },
        branch: String::new(),
        base_rev: target.data.merge_base.clone(),
        extras: vec![],
        notes: vec![format!(
            "PR #{} の先頭 {} を detached HEAD で取り出しました（差分の起点 {}）",
            target.number,
            short_rev(&target.data.head_sha),
            short_rev(&target.data.merge_base)
        )],
    };
    if let Some(p) = project {
        place_extras(&repo.root, &path, p, &mut place);
    }
    board
        .set_epic_workdir(
            epic.id,
            &place.workdir.display().to_string(),
            None,
            Some(&place.base_rev),
        )
        .map_err(|e| e.to_string())?;
    board
        .set_worktree_extras(epic.id, &place.extras)
        .map_err(|e| e.to_string())?;
    Ok(place.notes)
}

/// レビュー用の Epic を閉じたときの片付け: worktree を残りがあっても消し、取り込んだ ref を消す。
/// 同じ PR の閉じていない別のレビュー用の Epic があれば ref は残す。
pub fn finish_review_epic(board: &Board, epic: &Epic) -> Result<Vec<String>, String> {
    let Some(t) = board.pr_review_target(epic.id).map_err(|e| e.to_string())? else {
        return Ok(vec![]);
    };
    let mut done = vec![];
    match finish_worktree(epic, &[], true)? {
        Finished::Removed | Finished::Cleaned(_) => done.push("worktree を消しました".to_string()),
        _ => {}
    }
    let others = board
        .pr_review_targets()
        .map_err(|e| e.to_string())?
        .into_iter()
        .any(|o| {
            o.epic_id != epic.id
                && o.project_id == t.project_id
                && o.number == t.number
                && board
                    .get_epic(o.epic_id)
                    .is_ok_and(|e| !e.state.is_finished())
        });
    if !others && let Ok(repo) = Repo::discover(&canonical(Path::new(&epic.cwd))) {
        let main = Repo {
            root: repo.main_root().map_err(|e| e.to_string())?,
        };
        for which in ["head", "base"] {
            let r = ccc2_board::pr_review::pr_ref(t.number, which);
            main.delete_ref(&r).map_err(|e| e.to_string())?;
        }
        done.push(format!(
            "{} を消しました",
            ccc2_board::pr_review::pr_ref(t.number, "*")
        ));
    }
    board
        .set_pr_review_fetch(epic.id, ccc2_board::FetchState::Cleaned, None, None)
        .map_err(|e| e.to_string())?;
    Ok(done)
}

/// シンボリックリンクなどをたどった実際のパス（無ければそのまま）。
fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// `..` と `.` をたどってパスを整える（ファイルシステムは見ない）。
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// Project の「共有するディレクトリ」「複製するファイル」を worktree に置く。
fn place_extras(repo_root: &Path, wt_root: &Path, p: &Project, place: &mut Workplace) {
    let pdir = canonical(Path::new(&p.dir));
    let Ok(rel) = pdir.strip_prefix(repo_root) else {
        if !p.shared.is_empty() || !p.copied.is_empty() {
            place.notes.push(format!(
                "Project のディレクトリ {} がリポジトリ {} の中に無いため、共有・複製はしません",
                p.dir,
                repo_root.display()
            ));
        }
        return;
    };
    let wt_pdir = wt_root.join(rel);
    // worktree の中の場所なら、リポジトリの根からの相対パス（コミットと取り残しの確認から除く）
    let mut extra = |at: &Path| {
        if let Ok(r) = at.strip_prefix(wt_root) {
            place.extras.push(r.display().to_string());
        }
    };
    let mut notes = vec![];
    for e in &p.shared {
        let target = normalize(&pdir.join(e));
        let link = normalize(&wt_pdir.join(e));
        if link.symlink_metadata().is_ok() {
            if std::fs::read_link(&link).ok().as_deref() != Some(target.as_path()) {
                notes.push(format!(
                    "共有するディレクトリ {e} は worktree に既にあるため、共有しません"
                ));
            } else {
                extra(&link);
            }
            continue;
        }
        let made = std::fs::create_dir_all(&target)
            .and_then(|_| std::fs::create_dir_all(link.parent().unwrap_or(wt_root)))
            .and_then(|_| std::os::unix::fs::symlink(&target, &link));
        match made {
            Ok(()) => extra(&link),
            Err(err) => notes.push(format!("共有するディレクトリ {e} を置けません: {err}")),
        }
    }
    for e in &p.copied {
        let src = normalize(&pdir.join(e));
        let dst = normalize(&wt_pdir.join(e));
        if dst.symlink_metadata().is_ok() {
            extra(&dst);
            continue;
        }
        if !src.exists() {
            notes.push(format!(
                "複製するファイル {e} が {} にありません",
                pdir.display()
            ));
            continue;
        }
        let _ = std::fs::create_dir_all(dst.parent().unwrap_or(wt_root));
        // APFS なら複製（clonefile）。容量をほとんど使わず、書き換えても元は変わらない
        let ok = ["-cR", "-R"].iter().any(|flag| {
            std::process::Command::new("cp")
                .arg(flag)
                .arg(&src)
                .arg(&dst)
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        });
        if ok {
            extra(&dst);
        } else {
            notes.push(format!("複製するファイル {e} を複製できません"));
        }
    }
    place.notes.extend(notes);
}

/// 終わった Epic の worktree の後始末。
/// - 共有・複製以外に、コミットされていないファイル（生成物など）が残っていれば片付けず、それを返す
/// - ただし残ったものがすべて Project の「片付けで消してよいもの」（`cleanup` のパターン）に当たるなら、
///   知らせずに片付ける（target/ のような再生成できるビルド結果のため）
/// - 何も残っていなければ worktree を消す（ブランチと Change は残る）。`force` なら残っていても消す
pub fn finish_worktree(epic: &Epic, cleanup: &[String], force: bool) -> Result<Finished, String> {
    let Some(wd) = &epic.workdir else {
        return Ok(Finished::NoWorktree);
    };
    let wd = Path::new(wd);
    if !wd.exists() {
        return Ok(Finished::Removed);
    }
    let wt = Repo::discover(wd).map_err(|e| e.to_string())?;
    let main = Repo {
        root: wt.main_root().map_err(|e| e.to_string())?,
    };
    if main.root == wt.root {
        return Ok(Finished::NoWorktree); // worktree ではない（念のため本体は消さない）
    }
    let mut cleaned = vec![];
    if !force {
        // 中にサブエージェントの worktree などがあれば、それを先に片付ける（消すと中の変更も消えるため）
        let nested = crate::strays::nested_worktrees(&wt.root);
        if !nested.is_empty() {
            return Ok(Finished::Nested(nested));
        }
        let stray = wt
            .stray_files(&epic.worktree_extras)
            .map_err(|e| e.to_string())?;
        let (hit, rest): (Vec<String>, Vec<String>) = stray
            .into_iter()
            .partition(|f| ccc2_board::cleanup_matches_any(cleanup, f));
        if !rest.is_empty() {
            return Ok(Finished::Kept {
                files: rest,
                cleanable: hit,
            });
        }
        cleaned = hit;
    }
    main.remove_worktree(&wt.root).map_err(|e| e.to_string())?;
    Ok(if cleaned.is_empty() {
        Finished::Removed
    } else {
        Finished::Cleaned(cleaned)
    })
}

#[derive(Debug, PartialEq)]
pub enum Finished {
    NoWorktree,
    Removed,
    /// 残っていたものがすべて「片付けで消してよいもの」に当たったので、それごと消した
    Cleaned(Vec<String>),
    /// 取り残されたファイルがあるので残した。`files` は「片付けで消してよいもの」に当たらないもの、
    /// `cleanable` は当たるもの（片付けるときには一緒に消える）
    Kept {
        files: Vec<String>,
        cleanable: Vec<String>,
    },
    /// 中に別の worktree（サブエージェントのものなど）があるので、それが片付くまで待つ
    Nested(Vec<PathBuf>),
}

pub fn epic_branch(board: &Board, epic_id: i64) -> Result<String, String> {
    Ok(format!(
        "ccc/{}/epic-{epic_id}",
        board.board_id().map_err(|e| e.to_string())?
    ))
}

fn repo_head(repo: &Repo) -> String {
    repo.rev("HEAD").unwrap_or_else(|_| "HEAD".into())
}

/// Epic の成果の Change の ID。開き直して新しい Change にした回は、回の番号を付ける。
pub fn change_id_for(epic: &Epic) -> String {
    let id = format!(
        "{:016x}",
        crate::config::fnv(format!("{}:{}:{}", epic.id, epic.cwd, epic.created_at).as_bytes())
    );
    if epic.change_round > 0 {
        format!("{id}-r{}", epic.change_round)
    } else {
        id
    }
}

/// 完了した Epic の成果を Change として積む。積んだらその説明を返す。
pub fn register_change(board: &Board, epic: &Epic) -> Result<Option<String>, String> {
    let (Some(workdir), Some(branch), Some(base_rev)) =
        (&epic.workdir, &epic.branch, &epic.base_rev)
    else {
        return Ok(None);
    };
    // 載せ替えの衝突を直す Epic なら、フィーチャーブランチをその結果に動かす（成果は Change にしない）
    if let Some(fid) = restack_fix_of(epic) {
        let wt = Repo::discover(Path::new(workdir)).map_err(|e| e.to_string())?;
        let _ = wt.commit_all(
            &format!("ccc2: Epic #{} {}", epic.id, epic.display_title()),
            &epic.worktree_extras,
        );
        return ccc2_mcp::features::finish_restack_fix(board, epic, fid).map(Some);
    }
    // 競合の解消の Epic なら、元の Change を更新する（同じ change_id で積み直す）
    let resolved = resolves_change(epic).and_then(|id| board.get_change(id).ok());
    let cid = resolved
        .as_ref()
        .map(|c| c.change_id.clone())
        .unwrap_or_else(|| change_id_for(epic));
    let msg = format!(
        "ccc2: Epic #{} {}\n\n{}: {cid}\n",
        epic.id,
        epic.display_title(),
        ccc2_stack::TRAILER
    );
    let Some(Stacked {
        change: c, commits, ..
    }) = commit_and_stack(
        board,
        epic,
        (workdir, branch, base_rev),
        cid,
        &msg,
        epic.display_title(),
    )?
    else {
        board
            .add_message(&ccc_msg(
                Some(epic.id),
                MessageKind::System,
                "変更はありませんでした（Change は作りません）。",
            ))
            .map_err(|e| e.to_string())?;
        return Ok(None);
    };
    // 記録しただけでは Main session に知らせない（マージした・止まったときに知らせる）。
    // hold の Epic だけは、人間の判断が要るので知らせる
    let target = branch_label(&c.base_branch).to_string();
    let (text, notify) = if resolved.is_some() {
        (
            format!(
                "Epic #{} で解消した内容で Change #{} を更新しました。{target} へもう一度自動でマージします",
                epic.id, c.id
            ),
            false,
        )
    } else if c.state == ChangeState::Held {
        (
            format!(
                "Epic #{} の成果を Change #{}（{} コミット）として記録し、マージの確認待ちにしました（hold）。人間が決めたら merge_approve(epic_id={}) で {target} へマージします",
                epic.id, c.id, commits, epic.id
            ),
            true,
        )
    } else {
        (
            format!(
                "Epic #{} の成果を Change #{}（{} コミット）として記録し、{target} へのマージの順番待ちに入れました",
                epic.id, c.id, commits
            ),
            false,
        )
    };
    board
        .add_message(
            &ccc_msg(Some(epic.id), MessageKind::System, text.clone())
                .reference(format!("change:{}", c.id))
                .notify(notify),
        )
        .map_err(|e| e.to_string())?;
    Ok(Some(text))
}

/// [`commit_and_stack`] で積んだもの。
struct Stacked {
    change: Change,
    /// 積んだときのブランチの先頭
    head: String,
    /// 分岐元から積んだコミットの数
    commits: usize,
}

/// Epic の worktree（`at`: 作業ディレクトリ・ブランチ・分岐元）の変更を `message` でコミットし、
/// 分岐元からの分を Change（`cid`・`title`）として積んで、Epic の成果物に記録する。
/// 分岐元からのコミットが無ければ何も積まずに None。
fn commit_and_stack(
    board: &Board,
    epic: &Epic,
    at: (&str, &str, &str),
    cid: String,
    message: &str,
    title: String,
) -> Result<Option<Stacked>, String> {
    let (workdir, branch, base_rev) = at;
    // 競合の解消の Epic は元の Change の基準のブランチを受け継いでいる（Change の基準のブランチは変えない）
    let base_branch = epic_base_branch(board, epic)?;
    let wt = Repo::discover(Path::new(workdir)).map_err(|e| e.to_string())?;
    wt.commit_all(message, &epic.worktree_extras)
        .map_err(|e| e.to_string())?;
    let main = Repo {
        root: wt.main_root().map_err(|e| e.to_string())?,
    };
    let commits = main.commits(base_rev, branch).map_err(|e| e.to_string())?;
    if commits.is_empty() {
        return Ok(None);
    }
    let head = main.rev(branch).map_err(|e| e.to_string())?;
    let change = board
        .add_change(&NewChange {
            epic_id: Some(epic.id),
            repo: main.root.display().to_string(),
            branch: branch.to_string(),
            base_rev: base_rev.to_string(),
            head_rev: head.clone(),
            change_id: cid,
            title,
            base_branch,
            held: epic.hold,
        })
        .map_err(|e| e.to_string())?;
    record_change_artifact(board, epic.id, &change)?;
    Ok(Some(Stacked {
        change,
        head,
        commits: commits.len(),
    }))
}

/// 積んだ Change を Epic の成果物として記録する（同じ Change なら 1 件のまま）。
fn record_change_artifact(board: &Board, epic_id: i64, c: &Change) -> Result<(), String> {
    board
        .add_artifact(&NewArtifact {
            epic_id,
            task_seq: None,
            kind: ArtifactKind::Change,
            location: format!("Change #{}", c.id),
            note: format!("{}（ブランチ {}）", c.title, c.branch),
            created_by: "ccc".into(),
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Epic Agent が頼んだ区切りの Change を積む（`change_checkpoint`）。
/// それまでの成果を別の Change の ID で積み、Epic の成果の起点をそこまで進める
/// （Epic を閉じたときの Change は、区切りより後の分だけになる）。
pub fn checkpoint_change(board: &Board, epic: &Epic, title: &str) -> Result<String, String> {
    let (Some(workdir), Some(branch), Some(base_rev)) =
        (&epic.workdir, &epic.branch, &epic.base_rev)
    else {
        return Err("worktree が無いため、区切りの Change を作れません".into());
    };
    let n = epic.checkpoint_count + 1;
    let cid = format!("{}-{n}", change_id_for(epic));
    let msg = format!(
        "ccc2: Epic #{} {}（区切り {n}: {title}）\n\n{}: {cid}\n",
        epic.id,
        epic.display_title(),
        ccc2_stack::TRAILER
    );
    let Some(Stacked {
        change: c, head, ..
    }) = commit_and_stack(
        board,
        epic,
        (workdir, branch, base_rev),
        cid,
        &msg,
        format!("{}（{title}）", epic.display_title()),
    )?
    else {
        return Err("前の区切りから変更がありません".into());
    };
    board
        .set_epic_workdir(epic.id, workdir, Some(branch), Some(&head))
        .map_err(|e| e.to_string())?;
    board
        .set_checkpoint_count(epic.id, n)
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "Epic #{} の区切りの成果を Change #{}「{}」として記録しました。{} へ自動でマージします",
        epic.id,
        c.id,
        c.title,
        branch_label(&c.base_branch)
    ))
}

/// Change を積み直すための材料。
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

/// 長い一覧を、先頭の `n` 件と残りの件数にまとめる。
fn shorten_list(v: &[String], n: usize) -> String {
    if v.len() <= n {
        v.join(", ")
    } else {
        format!("{} ほか {} 件", v[..n].join(", "), v.len() - n)
    }
}

/// マージを待っている理由の頭（未コミットの変更・テストの失敗・その他）。
const BLOCKED_DIRTY: &str = "未コミットの変更";
const BLOCKED_TEST: &str = "テストの失敗";
const BLOCKED_OTHER: &str = "その他";

/// マージの前のテストが動いているもの（当て先のブランチごとに 1 つ）。
pub struct RunningCheck {
    pub change: i64,
    pub base_rev: String,
    pub head: String,
    pub rx: std::sync::mpsc::Receiver<Result<ccc2_stack::CheckOutcome, String>>,
}

/// マージの順番待ちの、オーケストレーターが持つ状態。
#[derive(Default)]
pub struct MergeQueue {
    /// （リポジトリ, 当て先）ごとに動いているテスト
    pub running: std::collections::HashMap<(String, String), RunningCheck>,
    /// 未コミットの変更で待っている Change を、最後に試した時刻
    pub dirty_at: std::collections::HashMap<i64, std::time::Instant>,
    /// 衝突した Change を最後に試したときの印（当て先の先頭と、終わった解消の Epic の数）。変わったら試し直す
    pub conflict_seen: std::collections::HashMap<i64, String>,
}

/// 未コミットの変更で待っている Change を、もう一度試すまでの間。
const DIRTY_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

/// Change の Project（Change を作った Epic の Project）。
fn project_of(board: &Board, c: &Change) -> Option<Project> {
    c.epic_id
        .and_then(|id| board.get_epic(id).ok())
        .and_then(|e| e.project_id)
        .and_then(|id| board.get_project(id).ok())
}

/// マージの順番待ちを進める（オーケストレーターが数秒ごとに呼ぶ）。知らせた文を返す（ログ用）。
/// - 閉じた Epic の成果（区切りの成果は Epic が動いていても）を、当て先ごとに古い順にマージする
/// - 衝突・テストの失敗は、何も変えずに直しの Epic を自動で起こす（2 回失敗したら起こさない）
/// - 未コミットの変更は、1 度だけ知らせて 1 分ごとに試し直す
/// - Project にマージの前のテストがあれば、積み直した結果で裏のスレッドで流し、通ってから進める
pub fn process_merge_queue(board: &Board, paths: &Paths, q: &mut MergeQueue) -> Vec<String> {
    let mut out = vec![];
    // 1. 終わったテストの結果を受け取る
    let keys: Vec<(String, String)> = q.running.keys().cloned().collect();
    for k in keys {
        let got = match q.running.get(&k).map(|r| r.rx.try_recv()) {
            Some(Ok(r)) => r,
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => continue,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                Err("テストのスレッドが止まりました".to_string())
            }
            None => continue,
        };
        let r = q.running.remove(&k).expect("ある");
        let Ok(c) = board.get_change(r.change) else {
            continue;
        };
        if c.state != ChangeState::Stacked {
            continue; // 途中で取り下げた
        }
        match got {
            Ok(res) if res.ok => {
                let repo = Repo {
                    root: PathBuf::from(&c.repo),
                };
                // 進めるのはロックの中で。取れなければ積み直しからやり直す（テストも流し直す）
                let Ok(_lock) = repo.lock(ccc2_stack::LOCK_WAIT) else {
                    let _ = board.set_change_blocked(c.id, None);
                    continue;
                };
                out.extend(advance(board, &repo, &c, &r.base_rev, &r.head, q, true));
            }
            Ok(res) => out.extend(test_failed(board, &c, &res.tail)),
            Err(e) => out.extend(block(board, &c, BLOCKED_OTHER, &e, true)),
        }
    }
    // 2. 順番待ちの Change を進める
    let Ok(all) = board.list_changes() else {
        return out;
    };
    let Ok(epics) = board.list_epics() else {
        return out;
    };
    let mut queue: Vec<&Change> = all
        .iter()
        .filter(|c| c.state == ChangeState::Stacked)
        .collect();
    queue.sort_by_key(|c| c.id);
    for c in queue {
        let key = (c.repo.clone(), change_base(board, c));
        if q.running.contains_key(&key) {
            continue; // 同じ当て先のテストが動いている（終わってから次へ）
        }
        if !ready(board, &epics, &all, c) {
            continue;
        }
        if c.conflict.is_some() {
            // 衝突したもの: 当て先が進んだか、解消の Epic が終わった（失敗・中止を含む）ときだけ試し直す
            let head = Repo {
                root: PathBuf::from(&c.repo),
            }
            .try_rev(&format!("refs/heads/{}", key.1))
            .unwrap_or_default();
            let fixing = format!("resolve:{}", c.id);
            let ended = epics
                .iter()
                .filter(|x| x.base.as_deref() == Some(fixing.as_str()) && x.state.is_finished())
                .count();
            let mark = format!("{head}:{ended}");
            if q.conflict_seen.get(&c.id) == Some(&mark) {
                continue;
            }
            q.conflict_seen.insert(c.id, mark);
        }
        if c.blocked
            .as_deref()
            .is_some_and(|b| b.starts_with(BLOCKED_TEST))
        {
            continue; // 直しの Epic を待っている（直すと記録が更新されて理由が消える）
        }
        if c.conflict.is_none()
            && c.blocked
                .as_deref()
                .is_some_and(|b| b.starts_with(BLOCKED_OTHER))
        {
            // その他の理由で止まったもの: 当て先が動いたときだけ試し直す（同じ知らせを繰り返さない）
            let head = Repo {
                root: PathBuf::from(&c.repo),
            }
            .try_rev(&format!("refs/heads/{}", key.1))
            .unwrap_or_default();
            let mark = format!("other:{head}");
            if q.conflict_seen.get(&c.id) == Some(&mark) {
                continue;
            }
            q.conflict_seen.insert(c.id, mark);
        }
        if c.blocked
            .as_deref()
            .is_some_and(|b| b.starts_with(BLOCKED_DIRTY))
            && q.dirty_at
                .get(&c.id)
                .is_some_and(|t| t.elapsed() < DIRTY_RETRY)
        {
            continue;
        }
        out.extend(merge_one(board, paths, c, q));
    }
    out
}

/// 閉じた Epic で、成果をまだ変更スタックに積んでいないか。
/// Epic Agent の名前が記録されていない Epic（開き直した後、起動に失敗した扱いのまま閉じたなど）は、
/// worktree が残っているものだけ（積む前に片付いたものを、積めないと知らせ続けないため）。
/// ブランチの無い Epic は積まない（積むものが無い）。
pub fn needs_change(t: &Epic) -> bool {
    t.state == EpicState::Done
        && !t.change_registered
        && t.branch.is_some()
        && (t.agent.is_some()
            || (!t.worktree_done
                && t.workdir
                    .as_deref()
                    .is_some_and(|w| std::path::Path::new(w).is_dir())))
}

/// 順番が来ているか（Epic が閉じている・依存する Epic の成果がマージ済み・当て先が使える）。
fn ready(board: &Board, epics: &[Epic], all: &[Change], c: &Change) -> bool {
    let Some(e) = c.epic_id.and_then(|id| epics.iter().find(|e| e.id == id)) else {
        return true;
    };
    // 閉じた成果は Epic が終わってから。区切りの成果（別の change_id）は Epic が動いていてもよい
    let main_change = c.change_id == change_id_for(e)
        || resolves_change(e).is_some()
        || c.change_id.starts_with(&format!("{}-r", change_id_for(e)));
    if main_change && e.state != EpicState::Done {
        return false;
    }
    // 解消の Epic が動いていれば待つ。閉じていても、成果をまだ Change に記録していなければ待つ
    // （記録の前に試すと古い中身のまま衝突し、要らない解消の Epic を起こす）
    let fixing = format!("resolve:{}", c.id);
    if epics.iter().any(|x| {
        x.base.as_deref() == Some(fixing.as_str()) && (!x.state.is_finished() || needs_change(x))
    }) {
        return false;
    }
    // base=epic:<番号> で積んだ Epic は、元の Epic の成果がマージされるまで待つ
    if let Some(parent) = e
        .base
        .as_deref()
        .and_then(|b| b.strip_prefix("epic:"))
        .and_then(|n| n.parse::<i64>().ok())
        && all
            .iter()
            .any(|x| x.epic_id == Some(parent) && x.state.is_open() && x.id < c.id)
    {
        return false;
    }
    // 載せ替えの衝突の印がある当て先は、土台が決まるまで待つ
    if let Some(p) = project_of(board, c)
        && let Ok(Some(f)) = board.project_feature(p.id, &c.base_branch)
        && f.conflict.is_some()
    {
        return false;
    }
    let _ = board;
    true
}

/// 1 つの Change をマージする（テストがあれば裏で流し始める）。
fn merge_one(board: &Board, paths: &Paths, c: &Change, q: &mut MergeQueue) -> Vec<String> {
    let repo = Repo {
        root: PathBuf::from(&c.repo),
    };
    if !repo.root.is_dir() {
        return vec![];
    }
    let base = change_base(board, c);
    if base == "HEAD" {
        return block(
            board,
            c,
            BLOCKED_OTHER,
            "当て先のブランチが分からない（ブランチを開いていない状態で始めた）ため、マージできません。change_drop で取り下げてください",
            true,
        );
    }
    if !check_base(board, &repo, &base, &[c]).unwrap_or(false) {
        return vec![];
    }
    let project = project_of(board, c);
    if let Some(p) = &project {
        // 幹への直接のマージを許さない Project では、幹へはマージしない（PR を通してだけ入る）
        if !p.trunk_merge && p.trunk.as_deref() == Some(base.as_str()) {
            let _ = board.set_change_state(c.id, ChangeState::Held, None);
            let t = format!(
                "Change #{}「{}」の当て先は幹 {base} ですが、Project {} は幹への直接のマージを許していないので、マージの確認待ちにしました。フィーチャーブランチへ移すなら、新しい Epic でやり直してください",
                c.id, c.title, p.name
            );
            let _ = board.add_message(
                &ccc_msg(c.epic_id, MessageKind::Decision, t.clone())
                    .reference(format!("change:{}", c.id))
                    .notify(true),
            );
            return vec![t];
        }
        if let Ok(Some(f)) = board.project_feature(p.id, &base)
            && f.state.is_finished()
        {
            return block(
                board,
                c,
                BLOCKED_OTHER,
                &format!(
                    "当て先 {base} は{}なので、マージしません。後継のブランチへ付け替えるか（feature_update の successor）、change_drop で取り下げてください",
                    f.state.label()
                ),
                true,
            );
        }
    }
    // 当て先への積み直し〜進めるまでは、リポジトリ共通のロックの中で行う（ほかのアカウントの ccc2 と同時に進めない）。
    // 取れなければ次の呼び出しでやり直す
    let Ok(_lock) = repo.lock(ccc2_stack::LOCK_WAIT) else {
        return vec![];
    };
    let prepared = match repo.prepare_merge(&base, &items(&[c])) {
        Ok(Ok(p)) => p,
        Ok(Err(conflict)) => {
            let files = conflict.files.join(", ");
            let _ = board.set_change_conflict(c.id, Some(&files));
            let started = match ccc2_mcp::features::start_change_fix(
                board,
                c,
                ccc2_mcp::features::FixWhy::Conflict(&files),
                "",
                "ccc",
                true,
            ) {
                Ok(e) => format!("解消の Epic #{} を自動で起こしました", e.id),
                Err(why) => format!(
                    "{why}。人間の判断を待ってください（直すなら change_resolve、やめるなら change_drop）"
                ),
            };
            let t = format!(
                "Change #{}「{}」は、{base} の今の内容と衝突するためマージしていません（{files}。何も変えていません）。{started}",
                c.id, c.title
            );
            let _ = board.add_message(
                &ccc_msg(c.epic_id, MessageKind::Decision, t.clone())
                    .reference(format!("change:{}", c.id))
                    .notify(true),
            );
            return vec![t];
        }
        Err(e) => return block(board, c, BLOCKED_OTHER, &e.to_string(), true),
    };
    if prepared.head == prepared.base_rev {
        return finished(
            board,
            c,
            &base,
            None,
            "中身はすでに入っていました（何も変えていません）",
        );
    }
    let test = project
        .as_ref()
        .map(|p| p.merge_test.trim().to_string())
        .unwrap_or_default();
    if test.is_empty() {
        return advance(
            board,
            &repo,
            c,
            &prepared.base_rev,
            &prepared.head,
            q,
            false,
        );
    }
    // マージの前のテスト（裏のスレッド。終わったら次の呼び出しで受け取る）
    let dir = paths
        .worktrees()
        .join("checks")
        .join(format!("change-{}", c.id));
    let (tx, rx) = std::sync::mpsc::channel();
    let (r2, head, p2) = (repo.clone(), prepared.head.clone(), project);
    std::thread::spawn(move || {
        let res = r2
            .run_check(
                &head,
                &dir,
                &test,
                std::time::Duration::from_secs(30 * 60),
                40,
                &|wt: &Path| {
                    if let Some(p) = &p2 {
                        let mut place = Workplace {
                            workdir: wt.to_path_buf(),
                            branch: String::new(),
                            base_rev: String::new(),
                            extras: vec![],
                            notes: vec![],
                        };
                        place_extras(&r2.root, wt, p, &mut place);
                    }
                },
            )
            .map_err(|e| e.to_string());
        let _ = tx.send(res);
    });
    let _ = board.set_change_blocked(c.id, Some("マージの前のテストを流しています"));
    q.running.insert(
        (c.repo.clone(), base),
        RunningCheck {
            change: c.id,
            base_rev: prepared.base_rev,
            head: prepared.head,
            rx,
        },
    );
    vec![]
}

/// 積み直した先頭へ当て先を進める。
fn advance(
    board: &Board,
    repo: &Repo,
    c: &Change,
    from: &str,
    to: &str,
    q: &mut MergeQueue,
    tested: bool,
) -> Vec<String> {
    let base = change_base(board, c);
    match repo.advance_branch(&base, from, to) {
        Ok(ccc2_stack::Advance::Done) => {
            q.dirty_at.remove(&c.id);
            finished(
                board,
                c,
                &base,
                Some(to),
                if tested {
                    "マージの前のテストは通りました"
                } else {
                    ""
                },
            )
        }
        Ok(ccc2_stack::Advance::Moved) => {
            // 途中で当て先が動いた（人間のコミットなど）。次の呼び出しで積み直しからやり直す
            let _ = board.set_change_blocked(c.id, None);
            vec![]
        }
        Ok(ccc2_stack::Advance::Dirty(dir, files)) => {
            q.dirty_at.insert(c.id, std::time::Instant::now());
            let noted = c
                .blocked
                .as_deref()
                .is_some_and(|b| b.starts_with(BLOCKED_DIRTY));
            block(
                board,
                c,
                BLOCKED_DIRTY,
                &format!(
                    "{base} を開いている {} に未コミットの変更があるため、マージを待っています（衝突ではありません。何も変えていません）。未コミットのファイル: {}。人間がコミットするか片付けると、ccc2 が自動でマージします",
                    dir.display(),
                    shorten_list(&files, 10)
                ),
                !noted,
            )
        }
        Err(e) => block(board, c, BLOCKED_OTHER, &e.to_string(), true),
    }
}

/// マージした（またはすでに入っていた）。
fn finished(board: &Board, c: &Change, base: &str, rev: Option<&str>, note: &str) -> Vec<String> {
    let _ = board.set_change_state(c.id, ChangeState::Merged, None);
    let _ = board.set_change_blocked(c.id, None);
    let mut t = match rev {
        Some(r) => format!(
            "Change #{}「{}」を {base} にマージしました（{}）",
            c.id,
            c.title,
            &r[..r.len().min(10)]
        ),
        None => format!("Change #{}「{}」: {note}", c.id, c.title),
    };
    if rev.is_some() && !note.is_empty() {
        t.push_str(&format!("。{note}"));
    }
    // 自動で解消した結果なら、その Epic を示す（差分は解消の Epic のブランチで見られる）
    if let Some(fix) = board.list_epics().ok().and_then(|v| {
        v.into_iter()
            .filter(|e| e.base.as_deref() == Some(format!("resolve:{}", c.id).as_str()))
            .filter(|e| e.state == EpicState::Done)
            .max_by_key(|e| e.id)
    }) {
        t.push_str(&format!(
            "。衝突・テストの失敗を Epic #{} で解消した内容です（解消の差分はその Epic のブランチ {} で見られます）",
            fix.id,
            fix.branch.as_deref().unwrap_or("?")
        ));
    }
    if let Some(p) = project_of(board, c)
        && let Ok(Some(f)) = board.project_feature(p.id, base)
        && f.state == FeatureState::InReview
    {
        t.push_str(
            "。レビュー待ちのブランチなので、人間に push して PR を更新してもらってください",
        );
    }
    // 答えの要らない知らせ: Main session をすぐには起こさず、次の入力に添えて渡す（Epic #222 の A4）
    let _ = board.add_quiet_message(
        &ccc_msg(c.epic_id, MessageKind::Report, t.clone())
            .reference(format!("change:{}", c.id))
            .notify(true),
    );
    vec![t]
}

/// マージを待たせる理由を記録する（`notify` なら Main session にも知らせる）。
fn block(board: &Board, c: &Change, kind: &str, text: &str, notify: bool) -> Vec<String> {
    let _ = board.set_change_blocked(c.id, Some(&format!("{kind}: {text}")));
    if !notify {
        return vec![];
    }
    let t = format!(
        "Change #{}「{}」をマージできません（{kind}）: {text}",
        c.id, c.title
    );
    let _ = board.add_message(
        &ccc_msg(c.epic_id, MessageKind::Decision, t.clone())
            .reference(format!("change:{}", c.id))
            .notify(true),
    );
    vec![t]
}

/// マージの前のテストが落ちた: 何も変えず、直しの Epic を自動で起こす。
fn test_failed(board: &Board, c: &Change, tail: &str) -> Vec<String> {
    // 解消・直しの Epic で直した後にまた落ちたら、失敗として数える
    let fixed_before = board.list_epics().ok().is_some_and(|v| {
        v.iter().any(|e| {
            e.base.as_deref() == Some(format!("resolve:{}", c.id).as_str())
                && e.state == EpicState::Done
        })
    });
    if fixed_before {
        let _ = board.set_change_attempts(c.id, c.attempts + 1);
    }
    let c = board.get_change(c.id).unwrap_or_else(|_| c.clone());
    let started = match ccc2_mcp::features::start_change_fix(
        board,
        &c,
        ccc2_mcp::features::FixWhy::TestFailed(tail),
        "",
        "ccc",
        true,
    ) {
        Ok(e) => format!("直しの Epic #{} を自動で起こしました", e.id),
        Err(why) => format!(
            "{why}。人間の判断を待ってください（直すなら change_resolve、やめるなら change_drop）"
        ),
    };
    let short: Vec<&str> = tail
        .lines()
        .rev()
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    block(
        board,
        &c,
        BLOCKED_TEST,
        &format!(
            "積み直した結果でマージの前のテストが落ちたので、マージしていません（何も変えていません）。{started}。出力の末尾: {}",
            short.join(" / ")
        ),
        true,
    )
}

/// 取り込み済みになった Change を外す（人間が手でマージしたなど、ccc2 の外で当て先に入ったもの）。外したものの説明を返す。
pub fn refresh_merged(board: &Board) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let all = board.list_changes().map_err(|e| e.to_string())?;
    for c in all.iter().filter(|c| c.state.is_open()) {
        let repo = Repo {
            root: PathBuf::from(&c.repo),
        };
        if !repo.root.is_dir() {
            continue;
        }
        let base = change_base(board, c);
        if base != "HEAD" && !branch_exists(&repo, &base) {
            continue; // 当て先が無い（マージのときに知らせる）
        }
        let item = &items(&[c])[0];
        if repo.is_merged_into(&base, item).unwrap_or(false) {
            board
                .set_change_state(c.id, ChangeState::Merged, None)
                .map_err(|e| e.to_string())?;
            let text = format!(
                "Change #{}「{}」は {base} に入っていました（マージ済みにしました）",
                c.id, c.title
            );
            board
                .add_message(
                    &ccc_msg(c.epic_id, MessageKind::System, text.clone())
                        .reference(format!("change:{}", c.id)),
                )
                .map_err(|e| e.to_string())?;
            out.push(text);
        }
    }
    Ok(out)
}

/// 今あるデータからフィーチャーブランチへ移る（起動したとき・Epic が知らない当て先の名前を持ったとき。何度行っても同じ結果）。
/// - Project ごとに幹を決め、Epic の当て先の名前のうち幹でないものを、作業中のフィーチャーブランチとして登録する
///   （分岐元は幹、分岐の時点は幹との merge-base。手元に無いブランチは取り下げとして登録する）
/// - 初めて移ったときは、移った結果を Main session に 1 度知らせる
pub fn adopt_features(board: &Board) -> Vec<String> {
    let mut out = vec![];
    let Ok(projects) = board.list_projects() else {
        return out;
    };
    let epics = board.list_epics().unwrap_or_default();
    let mut summary = vec![];
    for p in projects.iter().filter(|p| !p.is_remote()) {
        // アカウント共通の印を開いて（ロックの中で、印に合わせてから）登録する。取れなければ次の見回りで
        let _ = ccc2_mcp::shared::with_shared(board, p, || {
            let p = board.get_project(p.id).map_err(|e| e.to_string())?;
            adopt_project(board, &p, &epics, &mut out, &mut summary);
            Ok(())
        });
    }
    if board
        .get_meta("features.migrated_notice")
        .ok()
        .flatten()
        .as_deref()
        == Some("0")
    {
        let _ = board.set_meta("features.migrated_notice", "1");
        if epics.is_empty() {
            return out; // 使い始めた Board（移るものが無い）
        }
        let held: Vec<String> = board
            .list_changes()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.state == ChangeState::Held)
            .map(|c| format!("#{}", c.id))
            .collect();
        let t = format!(
            "フィーチャーブランチ管理に切り替えました（完了した Epic は対象ブランチへ自動マージされます）。{}。{}Bundle の提案などは却下にしました。手元に残った PR 用ブランチ（ccc/<board-id>/pr-*）と統合ツリーの参照は消していません。default ブランチへの直接のマージは、どの Project も「許可」にしてあります。PR を通してだけ入れる Project（例: main へ squash マージするもの）は、人間に画面の Project の編集で「禁止」にしてもらってください",
            if summary.is_empty() {
                "Project はありません".to_string()
            } else {
                summary.join("。")
            },
            if held.is_empty() {
                String::new()
            } else {
                format!(
                    "前の仕組みで積んでいて、まだ取り込んでいなかった Change {} は、勝手にマージせずマージの確認待ちにしました（人間に確かめて merge_approve か change_drop）。",
                    held.join("・")
                )
            }
        );
        let _ = board.add_message(&ccc_msg(None, MessageKind::Decision, t.clone()).notify(true));
        out.push(t);
    }
    out
}

/// 1 つの Project の、今あるデータからの移り（`adopt_features` の中身）。
fn adopt_project(
    board: &Board,
    p: &Project,
    epics: &[Epic],
    out: &mut Vec<String>,
    summary: &mut Vec<String>,
) {
    let Ok(repo) = ccc2_mcp::features::project_repo(p) else {
        return;
    };
    let mine: Vec<&Epic> = epics
        .iter()
        .filter(|e| e.project_id == Some(p.id))
        .collect();
    let named: Vec<String> = mine
        .iter()
        .filter_map(|e| match e.base_branch.as_deref() {
            Some("") => legacy_base(board, &repo.root.display().to_string()),
            Some(b) => Some(b.to_string()),
            None => None,
        })
        .filter(|b| b != "HEAD")
        .collect();
    let p = if p.trunk.is_none() {
        // 幹: Epic の当て先に main / master があればそれ、無ければ最も多く使われている当て先
        let trunk = ["main", "master"]
            .into_iter()
            .find(|t| named.iter().any(|b| b == t))
            .map(str::to_string)
            .or_else(|| {
                let mut counts: Vec<(usize, &String)> = vec![];
                for b in &named {
                    match counts.iter_mut().find(|(_, x)| *x == b) {
                        Some(c) => c.0 += 1,
                        None => counts.push((1, b)),
                    }
                }
                counts.sort_by_key(|c| std::cmp::Reverse(c.0));
                counts.first().map(|(_, b)| (*b).clone())
            })
            .unwrap_or_else(|| ccc2_mcp::features::trunk_name(p, &repo));
        if board
            .set_project_branching(
                p.id,
                Some(&trunk),
                p.trunk_merge,
                p.pr_merge_method,
                &p.merge_test,
            )
            .is_err()
        {
            return;
        }
        board.get_project(p.id).unwrap_or_else(|_| p.clone())
    } else {
        p.clone()
    };
    let Ok(trunk) = ccc2_mcp::features::ensure_trunk(board, &p) else {
        return;
    };
    let mut added = vec![];
    let mut seen = std::collections::HashSet::new();
    for name in named.iter().filter(|b| **b != trunk.name) {
        if !seen.insert(name.clone()) {
            return;
        }
        if board.project_feature(p.id, name).ok().flatten().is_some() {
            return;
        }
        let exists = branch_exists(&repo, name);
        let fork = exists
            .then(|| repo.merge_base(&trunk.name, name).ok())
            .flatten();
        if board
            .add_feature(&NewFeature {
                project_id: Some(p.id),
                repo: repo.root.display().to_string(),
                name: name.clone(),
                kind: Some(FeatureKind::Feature),
                parent_id: Some(trunk.id),
                fork_rev: fork,
                state: Some(if exists {
                    FeatureState::Open
                } else {
                    FeatureState::Abandoned
                }),
            })
            .is_ok()
        {
            added.push(format!(
                "{name}（{}）",
                if exists {
                    "作業中"
                } else {
                    "手元に無いので取り下げ"
                }
            ));
        }
    }
    if !added.is_empty() {
        let t = format!(
            "Project {}: default ブランチ {}・フィーチャーブランチ {} を登録しました",
            p.name,
            trunk.name,
            added.join("・")
        );
        out.push(t.clone());
        summary.push(t);
    } else if board
        .get_meta("features.migrated_notice")
        .ok()
        .flatten()
        .as_deref()
        == Some("0")
    {
        summary.push(format!(
            "Project {}: default ブランチ {}",
            p.name, trunk.name
        ));
    }
}

/// 画面に出すための、リポジトリごとのまとめ。
pub struct RepoStack {
    pub repo: String,
    /// まだ片付いていない Change の当て先（無ければ、すべての Change のもの）
    pub bases: Vec<String>,
    pub changes: Vec<Change>,
}

pub fn overview(board: &Board) -> Vec<RepoStack> {
    let changes = board.list_changes().unwrap_or_default();
    let mut repos: Vec<String> = changes.iter().map(|c| c.repo.clone()).collect();
    repos.sort();
    repos.dedup();
    repos
        .into_iter()
        .map(|r| RepoStack {
            bases: {
                let mine: Vec<&Change> = changes.iter().filter(|c| c.repo == r).collect();
                let open: Vec<&Change> =
                    mine.iter().copied().filter(|c| c.state.is_open()).collect();
                let mut v: Vec<String> = (if open.is_empty() { mine } else { open })
                    .iter()
                    .map(|c| change_base(board, c))
                    .collect();
                v.sort();
                v.dedup();
                v
            },
            changes: changes.iter().filter(|c| c.repo == r).cloned().collect(),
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

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// テスト用のリポジトリ（a.txt と sub/x.txt。sub/build/ は ignore）と、アカウントの保存場所。
    fn setup() -> (tempfile::TempDir, PathBuf, Board, Paths) {
        let t = tempfile::tempdir().unwrap();
        let tmp = canonical(t.path());
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        std::fs::write(repo.join("sub/x.txt"), "x\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "build/\n.env\ndata/\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        let paths = Paths {
            dir: tmp.join("acct"),
        };
        (t, repo, Board::open_in_memory().unwrap(), paths)
    }

    /// worktree を用意して始め、`edit` で手を入れて完了させ、Change を積む。
    fn run_epic(
        board: &Board,
        paths: &Paths,
        new: NewEpic,
        project: Option<&Project>,
        edit: impl FnOnce(&Path),
    ) -> Epic {
        let t = board.create_epic(&new).unwrap();
        assign_worktree(board, paths, &t, project).unwrap();
        let t = board.get_epic(t.id).unwrap();
        edit(Path::new(t.workdir.as_deref().unwrap()));
        board.set_epic_state(t.id, EpicState::Done).unwrap();
        let t = board.get_epic(t.id).unwrap();
        register_change(board, &t).unwrap();
        t
    }

    /// マージの順番待ちを、裏のテストが終わるまで進める（最大 30 秒）。
    fn merge_now(board: &Board, paths: &Paths) -> Vec<String> {
        let mut q = MergeQueue::default();
        let mut out = process_merge_queue(board, paths, &mut q);
        let t = std::time::Instant::now();
        while !q.running.is_empty() && t.elapsed() < std::time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            out.extend(process_merge_queue(board, paths, &mut q));
        }
        out
    }

    /// Change を 1 つマージする。マージできたら当て先、できなければ知らせた文（無ければ待っている理由）を返す。
    fn merge_change_of(board: &Board, paths: &Paths, c: &Change) -> Result<String, String> {
        let texts = merge_now(board, paths);
        let c = board.get_change(c.id).unwrap();
        if c.state == ChangeState::Merged {
            Ok(c.base_branch)
        } else {
            Err(if texts.is_empty() {
                c.blocked.unwrap_or_default()
            } else {
                texts.join("\n")
            })
        }
    }

    #[test]
    fn epic_lifecycle_through_stack() {
        let (_t, repo, board, paths) = setup();
        let new = NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new("追記", "g")
        };
        run_epic(&board, &paths, new, None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap()
        });
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert!(changes[0].conflict.is_none());
        let ov = overview(&board);
        assert_eq!(ov[0].bases, vec!["main".to_string()]);

        // 閉じた Epic の成果は、当て先（main）へ自動でマージする（積み直して fast-forward。マージの commit は作らない）
        let before = git(&repo, &["rev-parse", "main"]);
        let msgs = merge_now(&board, &paths);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("main にマージしました"), "{}", msgs[0]);
        assert_eq!(board.list_changes().unwrap()[0].state, ChangeState::Merged);
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "1\n2\n");
        assert_eq!(git(&repo, &["rev-parse", "main^"]), before, "まっすぐ積む");
        assert!(
            git(&repo, &["log", "-1", "--format=%B", "main"]).contains("Ccc-Change: "),
            "どの Epic の成果かは trailer で分かる"
        );
        // 二度はマージしない・外で入ったものとしても数えない
        assert!(merge_now(&board, &paths).is_empty());
        assert!(refresh_merged(&board).unwrap().is_empty());
    }

    /// 開き直した Epic の成果: 前の Change がまだマージ待ちなら同じ Change を伸ばし、
    /// マージ済みなら新しい Change として、その先の分だけを記録する。記録した Change は成果物に残る。
    #[test]
    fn reopened_epic_extends_or_adds_a_change() {
        let (_t, repo, board, paths) = setup();
        let new = NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new("追記", "g")
        };
        let t = run_epic(&board, &paths, new, None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap()
        });
        let first = board.list_changes().unwrap()[0].clone();
        let arts = board.list_artifacts(t.id).unwrap();
        assert_eq!(arts.len(), 1);
        assert_eq!(arts[0].kind, ArtifactKind::Change);
        assert_eq!(arts[0].location, format!("Change #{}", first.id));

        // マージ待ちのまま開き直す → 同じ Change が伸びる
        let again = |edit: &str| {
            let t = board.reopen_epic(t.id).unwrap();
            let wd = PathBuf::from(t.workdir.clone().unwrap());
            std::fs::write(wd.join("a.txt"), edit).unwrap();
            board.set_epic_state(t.id, EpicState::Done).unwrap();
            let t = board.get_epic(t.id).unwrap();
            register_change(&board, &t).unwrap();
            t
        };
        again("1\n2\n3\n");
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 1, "同じ Change に足す");
        assert_ne!(changes[0].head_rev, first.head_rev);
        assert_eq!(board.list_artifacts(t.id).unwrap().len(), 1);

        // マージした後に開き直す → 新しい Change は前の Change の先から
        board
            .set_change_state(changes[0].id, ChangeState::Merged, None)
            .unwrap();
        let t2 = again("1\n2\n3\n4\n");
        assert_eq!(t2.change_round, 1);
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[1].base_rev, changes[0].head_rev);
        assert_ne!(changes[1].change_id, changes[0].change_id);
        assert_eq!(board.list_artifacts(t.id).unwrap().len(), 2);
    }

    #[test]
    fn worktree_cleanup_patterns_decide_auto_removal() {
        let (_t, repo, board, paths) = setup();
        let new = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new(title, "g")
        };
        let cleanup = vec!["build/".to_string(), "*.log".to_string()];
        // 残ったものがすべて「片付けで消してよいもの」に当たれば、知らせずに片付ける
        let t = run_epic(&board, &paths, new("当たる"), None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap();
            std::fs::create_dir_all(wd.join("sub/build/debug")).unwrap();
            std::fs::write(wd.join("sub/build/debug/app"), "b").unwrap();
            // コミットされずに残るのは ignore されたものだけ（ほかは Change に入る）
            std::fs::write(wd.join(".gitignore"), "build/\n.env\ndata/\n*.log\n").unwrap();
            std::fs::write(wd.join("run.log"), "l").unwrap();
        });
        match finish_worktree(&t, &cleanup, false).unwrap() {
            Finished::Cleaned(mut f) => {
                f.sort();
                assert_eq!(f, vec!["run.log".to_string(), "sub/build/".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        assert!(!Path::new(t.workdir.as_deref().unwrap()).exists());

        // 当たらないものが 1 つでもあれば片付けず、当たらないものと当たるものを分けて返す
        let t = run_epic(&board, &paths, new("当たらない"), None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n3\n").unwrap();
            std::fs::create_dir_all(wd.join("build")).unwrap();
            std::fs::write(wd.join("build/app"), "b").unwrap();
            std::fs::create_dir_all(wd.join("data")).unwrap();
            std::fs::write(wd.join("data/result.csv"), "1\n").unwrap();
        });
        match finish_worktree(&t, &cleanup, false).unwrap() {
            Finished::Kept { files, cleanable } => {
                assert_eq!(files, vec!["data/".to_string()]);
                assert_eq!(cleanable, vec!["build/".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        assert!(Path::new(t.workdir.as_deref().unwrap()).exists());
        // 設定が空（既定）なら、今まで通りすべて知らせる
        match finish_worktree(&t, &[], false).unwrap() {
            Finished::Kept { files, cleanable } => {
                assert_eq!(files.len(), 2, "{files:?}");
                assert!(cleanable.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn worktree_shares_outputs_and_keeps_strays() {
        let (_t, repo, board, paths) = setup();
        let pdir = repo.join("sub");
        std::fs::write(pdir.join(".env"), "SECRET=1\n").unwrap();
        let project = board
            .create_project(&NewProject {
                name: "p".into(),
                host: None,
                dir: pdir.display().to_string(),
                // data は ignore 済み、../out はリポジトリの中で ignore されていない
                shared: vec!["data".into(), "../out".into()],
                copied: vec![".env".into(), "missing.txt".into()],
                cleanup: vec![],
                instructions: String::new(),
            })
            .unwrap();
        let new = NewEpic {
            cwd: pdir.display().to_string(),
            project_id: Some(project.id),
            ..NewEpic::new("生成", "g")
        };
        let t = run_epic(&board, &paths, new, Some(&project), |wd| {
            // 作業場所は worktree の中の sub
            assert!(wd.ends_with("sub"), "{}", wd.display());
            // 相対パスで出した生成物が本来の場所に出る
            std::fs::write(wd.join("data/out.csv"), "1,2\n").unwrap();
            std::fs::write(wd.join("../out/report.txt"), "r\n").unwrap();
            // 複製したものを書き換えても元は変わらない
            std::fs::write(wd.join(".env"), "SECRET=changed\n").unwrap();
            // コードの変更と、ignore された場所に残した生成物
            std::fs::write(wd.join("x.txt"), "x\ny\n").unwrap();
            std::fs::create_dir_all(wd.join("build")).unwrap();
            std::fs::write(wd.join("build/tmp.bin"), "b").unwrap();
        });
        assert!(pdir.join("data/out.csv").exists());
        assert!(repo.join("out/report.txt").exists());
        assert_eq!(
            std::fs::read_to_string(pdir.join(".env")).unwrap(),
            "SECRET=1\n"
        );
        // Change にはコードの変更だけが入り、共有のリンクは入らない
        let files = git(
            &repo,
            &[
                "diff",
                "--name-only",
                t.base_rev.as_deref().unwrap(),
                t.branch.as_deref().unwrap(),
            ],
        );
        assert_eq!(files.trim(), "sub/x.txt", "{files}");

        // 取り残し（build/）があるので worktree は残し、頼まれたら消す
        match finish_worktree(&t, &[], false).unwrap() {
            Finished::Kept { files, cleanable } => {
                assert_eq!(files, vec!["sub/build/".to_string()]);
                assert!(cleanable.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(finish_worktree(&t, &[], true).unwrap(), Finished::Removed);
        assert!(!Path::new(t.workdir.as_deref().unwrap()).exists());
        // 本来の場所の生成物は消えない。ブランチも残る
        assert!(pdir.join("data/out.csv").exists());
        git(
            &repo,
            &["rev-parse", "--verify", t.branch.as_deref().unwrap()],
        );

        // やり直すと、同じブランチ・同じ起点で worktree を作り直す
        let base = t.base_rev.clone();
        assign_worktree(&board, &paths, &t, Some(&project)).unwrap();
        let again = board.get_epic(t.id).unwrap();
        assert!(
            Path::new(again.workdir.as_deref().unwrap())
                .join("x.txt")
                .exists()
        );
        assert_eq!(again.base_rev, base);
    }

    /// 同じ当て先へ並んだ Epic の成果は閉じた順にマージする。後の成果が先の成果と衝突したら、何も変えずに
    /// 解消の Epic を自動で起こす。解消の Epic を閉じると、同じ Change のまま自動でマージする
    #[test]
    fn conflict_is_resolved_into_the_same_change() {
        let (_t, repo, board, paths) = setup();
        let project = board
            .create_project(&NewProject {
                name: "p".into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        let mk = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(project.id),
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("一"), Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "one\n").unwrap()
        });
        run_epic(&board, &paths, mk("二"), Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "two\n").unwrap()
        });
        let before = git(&repo, &["rev-parse", "main"]);
        let texts = merge_now(&board, &paths);
        let changes = board.list_changes().unwrap();
        let (first, second) = (changes[0].clone(), changes[1].clone());
        assert_eq!(
            first.state,
            ChangeState::Merged,
            "先に閉じたものからマージする"
        );
        assert_eq!(second.state, ChangeState::Stacked);
        assert_eq!(
            second.conflict.as_deref(),
            Some("a.txt"),
            "a.txt の同じ行を変えたので衝突する"
        );
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "one\n");
        assert_ne!(git(&repo, &["rev-parse", "main"]), before);
        let fix = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("resolve:{}", second.id).as_str()))
            .expect("解消の Epic を自動で起こす");
        assert!(
            texts
                .iter()
                .any(|t| t.contains(&format!("解消の Epic #{}", fix.id))),
            "{texts:?}"
        );
        assert_eq!(fix.base_branch.as_deref(), Some("main"));
        assert!(fix.goal.contains("ask で相談"), "相談の条件を指示に書く");
        // 2 つ目の解消の Epic は起こさない（動いている間は待つ）
        assert!(merge_now(&board, &paths).is_empty());

        // 解消の Epic: 当て先の今の先頭の上で Change を合わせる途中の worktree ができる
        let notes = assign_worktree(&board, &paths, &fix, Some(&project)).unwrap();
        assert!(notes.iter().any(|n| n.contains("a.txt")), "{notes:?}");
        let t = board.get_epic(fix.id).unwrap();
        let wd = PathBuf::from(t.workdir.as_deref().unwrap());
        assert!(
            std::fs::read_to_string(wd.join("a.txt"))
                .unwrap()
                .contains("<<<<<<<")
        );
        // Epic Agent が直す（コミットは ccc2 が完了時にする）
        std::fs::write(wd.join("a.txt"), "one\ntwo\n").unwrap();
        board.set_epic_state(t.id, EpicState::Done).unwrap();
        let t = board.get_epic(t.id).unwrap();
        let msg = register_change(&board, &t).unwrap().unwrap();
        board.set_change_registered(t.id, true).unwrap(); // オーケストレーターと同じく、積んだ印を付ける
        assert!(msg.contains("更新しました"), "{msg}");

        // Change は増えず、元の Change が新しいブランチで衝突なしになり、自動でマージされる
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 2);
        let updated = changes.iter().find(|c| c.id == second.id).unwrap();
        assert!(updated.conflict.is_none(), "{:?}", updated.conflict);
        assert_eq!(updated.branch, t.branch.unwrap());
        assert_eq!(
            updated.epic_id, second.epic_id,
            "元の Epic の Change のまま"
        );
        let texts = merge_now(&board, &paths);
        assert_eq!(
            board.get_change(second.id).unwrap().state,
            ChangeState::Merged
        );
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "one\ntwo\n");
        assert!(
            texts
                .iter()
                .any(|x| x.contains(&format!("Epic #{} で解消した内容", fix.id))),
            "解消した結果であることを知らせる: {texts:?}"
        );
    }

    /// 解消の Epic が閉じてから、その成果を Change に記録するまでの間は、古い Change でマージを試し直さない
    /// （マージの順番待ちは成果の記録より先に回る。試し直すと古い中身のまま衝突し、要らない解消の Epic を起こしていた）
    #[test]
    fn closed_fix_waits_until_its_result_is_registered() {
        let (_t, repo, board, paths) = setup();
        let project = board
            .create_project(&NewProject {
                name: "p".into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        let mk = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(project.id),
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("一"), Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "one\n").unwrap()
        });
        run_epic(&board, &paths, mk("二"), Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "two\n").unwrap()
        });
        merge_now(&board, &paths);
        let second = board.list_changes().unwrap()[1].clone();
        let fixes = || {
            board
                .list_epics()
                .unwrap()
                .into_iter()
                .filter(|e| e.base.as_deref() == Some(format!("resolve:{}", second.id).as_str()))
                .collect::<Vec<_>>()
        };
        let fix = fixes().pop().expect("解消の Epic を自動で起こす");
        assign_worktree(&board, &paths, &fix, Some(&project)).unwrap();
        let t = board.get_epic(fix.id).unwrap();
        let wd = PathBuf::from(t.workdir.as_deref().unwrap());
        std::fs::write(wd.join("a.txt"), "one\ntwo\n").unwrap();
        // 閉じた（まだ成果を記録していない）
        board.set_epic_state(t.id, EpicState::Done).unwrap();
        let texts = merge_now(&board, &paths);
        assert!(texts.is_empty(), "{texts:?}");
        assert_eq!(fixes().len(), 1, "2 回目の解消の Epic を起こさない");
        assert_eq!(
            board.get_change(second.id).unwrap().state,
            ChangeState::Stacked
        );
        // 成果を記録したら、解消した内容でマージする
        register_change(&board, &board.get_epic(t.id).unwrap()).unwrap();
        board.set_change_registered(t.id, true).unwrap();
        merge_now(&board, &paths);
        assert_eq!(
            board.get_change(second.id).unwrap().state,
            ChangeState::Merged
        );
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "one\ntwo\n");
    }

    /// 解消の Epic が 2 回続けて失敗したら、自動では起こさない（人間の判断を待つ）
    #[test]
    fn repeated_fix_failures_stop_the_automatic_fix() {
        let (_t, repo, board, paths) = setup();
        let project = board
            .create_project(&NewProject {
                name: "p".into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        let mk = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(project.id),
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("一"), Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "one\n").unwrap()
        });
        merge_now(&board, &paths);
        // 2 つ目は main の古い先頭から始めたことにする（同じ行を変える）
        let e2 = board.create_epic(&mk("二")).unwrap();
        let wt = Repo { root: repo.clone() };
        let base = git(&repo, &["rev-parse", "main^"]);
        let path = paths.worktree_for(&repo, e2.id);
        let branch = epic_branch(&board, e2.id).unwrap();
        wt.create_worktree(&path, &branch, base.trim()).unwrap();
        board
            .set_epic_workdir(
                e2.id,
                &path.display().to_string(),
                Some(&branch),
                Some(base.trim()),
            )
            .unwrap();
        std::fs::write(path.join("a.txt"), "two\n").unwrap();
        board.set_epic_state(e2.id, EpicState::Done).unwrap();
        register_change(&board, &board.get_epic(e2.id).unwrap()).unwrap();
        let c = board.list_changes().unwrap()[1].clone();
        for round in 0..2 {
            merge_now(&board, &paths);
            let fix = board
                .list_epics()
                .unwrap()
                .into_iter()
                .filter(|e| e.base.as_deref() == Some(format!("resolve:{}", c.id).as_str()))
                .find(|e| !e.state.is_finished())
                .unwrap_or_else(|| panic!("{round} 回目の解消の Epic"));
            board.set_epic_state(fix.id, EpicState::Failed).unwrap();
        }
        let texts = merge_now(&board, &paths);
        assert!(
            texts.iter().any(|t| t.contains("自動では起こしません")),
            "{texts:?}"
        );
        assert_eq!(
            board
                .list_epics()
                .unwrap()
                .iter()
                .filter(|e| e.base.as_deref() == Some(format!("resolve:{}", c.id).as_str()))
                .count(),
            2
        );
    }

    /// 手動の Epic: 人間が画面で作った白紙の Epic を、Epic Agent が人間と決めた内容で埋め、
    /// 完了の報告 → Main session が閉じる → 成果が記録される、まで普通の Epic と同じ流れに乗る
    #[test]
    fn manual_epic_is_defined_in_dialogue_and_goes_to_the_stack() {
        let (_t, repo, _mem, paths) = setup();
        std::fs::create_dir_all(&paths.dir).unwrap();
        let db = paths.dir.join("board.db");
        let board = Board::open(&db).unwrap();
        let p = board
            .create_project(&NewProject {
                name: "web".into(),
                host: None,
                dir: repo.display().to_string(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
                instructions: String::new(),
            })
            .unwrap();
        let e = board.create_manual_epic(p.id).unwrap();
        assert!(e.manual && e.title.is_empty() && e.goal.is_empty());
        assert_eq!(e.cwd, repo.display().to_string());
        // Main session に作られたことを知らせる
        assert!(
            board
                .pending_main_notifications()
                .unwrap()
                .iter()
                .any(|m| m.epic_id == Some(e.id) && m.body.contains("手動の Epic"))
        );
        assign_worktree(&board, &paths, &e, Some(&p)).unwrap();
        board.set_epic_state(e.id, EpicState::Running).unwrap();

        // MCP の道具を本物の経路で呼ぶ（同じ DB を開いた Epic Agent と Main session）
        let server = |role| ccc2_mcp::Server {
            board: Board::open(&db).unwrap(),
            role,
            peers: None,
            root: None,
            seen: Default::default(),
            chat_db: None,
        };
        let call = |s: &ccc2_mcp::Server, name: &str, args: serde_json::Value| {
            let r = s
                .handle(&serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": args}
                }))
                .unwrap();
            (
                r["result"]["isError"].as_bool().unwrap_or(false),
                r["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )
        };
        let worker = server(ccc2_mcp::Role::Worker { epic_id: e.id });
        let main = server(ccc2_mcp::Role::Main);
        // 決まっていないうちは完了を報告できない
        let (err, text) = call(
            &worker,
            "report_done",
            serde_json::json!({"summary": "s", "criteria": []}),
        );
        assert!(
            err && text.contains("タイトル") && text.contains("完了条件"),
            "{text}"
        );
        // 人間と決めた内容を書く
        let (err, text) = call(
            &worker,
            "epic_define",
            serde_json::json!({"title": "README を直す", "goal": "誤字を直す", "criteria": ["README の誤字が無い"]}),
        );
        assert!(!err, "{text}");
        let (err, text) = call(
            &worker,
            "task_add",
            serde_json::json!({"title": "直す", "goal": "誤字が無い", "covers": [1]}),
        );
        assert!(!err, "{text}");
        let wd = PathBuf::from(board.get_epic(e.id).unwrap().workdir.unwrap());
        std::fs::write(wd.join("a.txt"), "1\nfixed\n").unwrap();
        let (err, text) = call(
            &worker,
            "task_update",
            serde_json::json!({"task": "1", "state": "done", "result": "直した"}),
        );
        assert!(!err, "{text}");
        let (err, text) = call(
            &worker,
            "report_done",
            serde_json::json!({"summary": "直した", "criteria": []}),
        );
        assert!(!err, "{text}");
        assert_eq!(board.get_epic(e.id).unwrap().state, EpicState::Reported);
        // Main session が閉じると、変更スタックに積まれる（オーケストレーターと同じ関数）
        let (err, text) = call(
            &main,
            "epic_close",
            serde_json::json!({"epic_id": e.id, "note": "確認した"}),
        );
        assert!(!err, "{text}");
        let e = board.get_epic(e.id).unwrap();
        assert_eq!(e.state, EpicState::Done);
        register_change(&board, &e).unwrap().unwrap();
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].title, "README を直す");
        // 普通の Epic では epic_define は使えない
        let n = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new("普通", "g")
            })
            .unwrap();
        let (err, _) = call(
            &server(ccc2_mcp::Role::Worker { epic_id: n.id }),
            "epic_define",
            serde_json::json!({"title": "x"}),
        );
        assert!(err);
    }

    #[test]
    fn checkpoint_splits_the_epic_into_changes() {
        let (_t, repo, board, paths) = setup();
        let e = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new("長い Epic", "g")
            })
            .unwrap();
        assign_worktree(&board, &paths, &e, None).unwrap();
        let e = board.get_epic(e.id).unwrap();
        let wd = PathBuf::from(e.workdir.as_deref().unwrap());
        std::fs::write(wd.join("a.txt"), "1\nfirst\n").unwrap();
        let msg = checkpoint_change(&board, &e, "前半").unwrap();
        assert!(msg.contains("前半"), "{msg}");
        // 変更が無ければ区切れない
        let e = board.get_epic(e.id).unwrap();
        assert!(checkpoint_change(&board, &e, "空").is_err());

        std::fs::write(wd.join("sub/x.txt"), "x\nsecond\n").unwrap();
        board.set_epic_state(e.id, EpicState::Done).unwrap();
        let e = board.get_epic(e.id).unwrap();
        register_change(&board, &e).unwrap().unwrap();
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 2);
        // 区切りの Change は前半だけ、閉じたときの Change は残りだけ
        let files = |c: &Change| git(&repo, &["diff", "--name-only", &c.base_rev, &c.head_rev]);
        assert_eq!(files(&changes[0]).trim(), "a.txt");
        assert_eq!(files(&changes[1]).trim(), "sub/x.txt");
        assert_ne!(changes[0].change_id, changes[1].change_id);
    }

    /// 作ったときの本体のブランチを覚え、本体のブランチを途中で切り替えても、分岐元とマージ先は同じブランチのまま。
    #[test]
    fn base_branch_is_remembered_even_if_the_main_checkout_switches() {
        let (_t, repo, board, paths) = setup();
        let t = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new("main の上で", "g")
            })
            .unwrap();
        assert_eq!(t.base_branch, None, "作った直後はまだ決めていない");
        // ccc2 が作られた直後に決める（本体の今のブランチ）
        assert_eq!(epic_base_branch(&board, &t).unwrap(), "main");
        // 人間が本体のブランチを切り替え、そこにコミットする
        git(&repo, &["checkout", "-q", "-b", "feat/other"]);
        std::fs::write(repo.join("other.txt"), "o\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "other"]);
        // worktree の分岐元は main（今の HEAD の feat/other ではない）
        let t = board.get_epic(t.id).unwrap();
        assign_worktree(&board, &paths, &t, None).unwrap();
        let t = board.get_epic(t.id).unwrap();
        let wd = PathBuf::from(t.workdir.clone().unwrap());
        assert!(
            !wd.join("other.txt").exists(),
            "feat/other から分岐していない"
        );
        assert_eq!(
            t.base_rev.as_deref().unwrap(),
            git(&repo, &["rev-parse", "main"]).trim()
        );
        std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap();
        board.set_epic_state(t.id, EpicState::Done).unwrap();
        register_change(&board, &board.get_epic(t.id).unwrap()).unwrap();
        let c = board.list_changes().unwrap()[0].clone();
        assert_eq!(c.base_branch, "main");
        // マージ先も main（本体で開いている feat/other ではない）
        let other = git(&repo, &["rev-parse", "feat/other"]);
        let branch = merge_change_of(&board, &paths, &c).unwrap();
        assert_eq!(branch, "main");
        assert_eq!(git(&repo, &["rev-parse", "feat/other"]), other);
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "1\n2\n");
    }

    /// 人間が指定したブランチは、分岐元にもマージ先にもなる。epic:<番号> は基準のブランチを受け継ぐ。
    #[test]
    fn specified_branch_is_both_the_start_and_the_merge_target() {
        let (_t, repo, board, paths) = setup();
        git(&repo, &["branch", "feat/x"]);
        git(&repo, &["checkout", "-q", "feat/x"]);
        std::fs::write(repo.join("x.txt"), "x\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "x"]);
        git(&repo, &["checkout", "-q", "main"]);
        let new = NewEpic {
            cwd: repo.display().to_string(),
            base_branch: Some("feat/x".into()),
            ..NewEpic::new("feat/x の上で", "g")
        };
        let parent = run_epic(&board, &paths, new, None, |wd| {
            assert!(wd.join("x.txt").exists(), "feat/x から分岐している");
            std::fs::write(wd.join("a.txt"), "1\nx\n").unwrap()
        });
        assert_eq!(
            board.get_epic(parent.id).unwrap().base_branch.as_deref(),
            Some("feat/x")
        );
        // base=epic:<番号> は、その Epic の基準のブランチを受け継ぐ（本体は main を開いている）
        let child = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                base: Some(format!("epic:{}", parent.id)),
                ..NewEpic::new("続き", "g")
            })
            .unwrap();
        assert_eq!(epic_base_branch(&board, &child).unwrap(), "feat/x");
        // base にブランチの名前を書いても、そのブランチが基準のブランチになる
        let named = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                base: Some("feat/x".into()),
                ..NewEpic::new("名前で", "g")
            })
            .unwrap();
        assert_eq!(epic_base_branch(&board, &named).unwrap(), "feat/x");

        let main_before = git(&repo, &["rev-parse", "main"]);
        let c = board.list_changes().unwrap()[0].clone();
        assert_eq!(c.base_branch, "feat/x");
        let branch = merge_change_of(&board, &paths, &c).unwrap();
        assert_eq!(branch, "feat/x");
        assert_eq!(git(&repo, &["show", "feat/x:a.txt"]), "1\nx\n");
        assert_eq!(
            git(&repo, &["rev-parse", "main"]),
            main_before,
            "main は変えない"
        );
        // 使えないブランチの名前は断る
        let bad = board.create_epic(&NewEpic {
            cwd: repo.display().to_string(),
            base_branch: Some("feat x".into()),
            ..NewEpic::new("x", "g")
        });
        assert!(bad.is_err());
    }

    /// 基準のブランチ（当て先）が消されていたら、黙って壊れずに理由を付けて知らせる（マージ・worktree）。
    #[test]
    fn missing_base_branch_is_reported_with_a_reason() {
        let (_t, repo, board, paths) = setup();
        git(&repo, &["branch", "feat/gone"]);
        let new = NewEpic {
            cwd: repo.display().to_string(),
            base_branch: Some("feat/gone".into()),
            ..NewEpic::new("消えるブランチの上で", "g")
        };
        run_epic(&board, &paths, new, None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\ng\n").unwrap()
        });
        let c = board.list_changes().unwrap()[0].clone();
        // PR のマージの後に消されたことにする
        git(&repo, &["branch", "-D", "feat/gone"]);
        let notices = |board: &Board| {
            board
                .recent_messages(500)
                .unwrap()
                .into_iter()
                .filter(|m| m.body.contains("基準のブランチ feat/gone がリポジトリ"))
                .count()
        };
        // マージしようとして気づき、理由を付けて知らせる（何も変えない）
        assert!(merge_change_of(&board, &paths, &c).is_err());
        assert_eq!(notices(&board), 1);
        // 何度見ても知らせは 1 度だけ
        assert!(merge_change_of(&board, &paths, &c).is_err());
        assert_eq!(notices(&board), 1);
        let m = board
            .recent_messages(500)
            .unwrap()
            .into_iter()
            .find(|m| m.body.contains("feat/gone"))
            .unwrap();
        assert!(m.notify_main != 0, "Main session に知らせる");
        assert!(m.body.contains(&format!("#{}", c.id)), "{}", m.body);
        // 同じブランチを基準にした新しい Epic は worktree を作れず、理由を返す
        let t = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                base_branch: Some("feat/gone".into()),
                ..NewEpic::new("x", "g")
            })
            .unwrap();
        let e = assign_worktree(&board, &paths, &t, None).unwrap_err();
        assert!(e.contains("feat/gone") && e.contains("ありません"), "{e}");
        // 前からある Epic は、worktree を片付けた後でも、自分のブランチから作り直せる（開き直し）
        let first = board.get_epic(c.epic_id.unwrap()).unwrap();
        finish_worktree(&first, &[], true).unwrap();
        assign_worktree(&board, &paths, &first, None).unwrap();
        let wd = board.get_epic(first.id).unwrap().workdir.unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(&wd).join("a.txt")).unwrap(),
            "1\ng\n"
        );
        // ブランチが戻れば、マージできる
        git(&repo, &["branch", "feat/gone", "main"]);
        assert_eq!(merge_change_of(&board, &paths, &c).unwrap(), "feat/gone");
    }

    /// 前からある Epic・Change は、前のリポジトリごとの基準のブランチ（stack.base:<repo>）を受け継ぐ。
    #[test]
    fn existing_epics_inherit_the_repository_base_branch() {
        let (_t, repo, board, _paths) = setup();
        git(&repo, &["branch", "release"]);
        board
            .set_meta(&format!("stack.base:{}", repo.display()), "release")
            .unwrap();
        let t = board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new("前からある", "g")
            })
            .unwrap();
        // 移行で '' になった Epic（前からある Epic）
        board.set_epic_base_branch(t.id, "").unwrap();
        let t = board.get_epic(t.id).unwrap();
        assert_eq!(epic_base_branch(&board, &t).unwrap(), "release");
        assert_eq!(
            board.get_epic(t.id).unwrap().base_branch.as_deref(),
            Some("release"),
            "決めたら覚える"
        );
        // 基準のブランチが分からない前からある Change も、リポジトリのものを使う
        let c = board
            .add_change(&NewChange {
                epic_id: None,
                repo: repo.display().to_string(),
                branch: "x".into(),
                base_rev: "a".into(),
                head_rev: "b".into(),
                change_id: "old".into(),
                title: "古い".into(),
                base_branch: String::new(),
                held: false,
            })
            .unwrap();
        assert_eq!(change_base(&board, &c), "release");
    }

    /// Project とそのリポジトリ（幹は main）。
    fn project_in(board: &Board, repo: &Path, trunk_merge: bool) -> Project {
        let p = board
            .create_project(&NewProject {
                name: "demo-web".into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        board
            .set_project_branching(p.id, Some("main"), trunk_merge, PrMergeMethod::Squash, "")
            .unwrap();
        board.get_project(p.id).unwrap()
    }

    /// Epic をフィーチャーブランチに当てると、そこから分かれ、閉じた成果はそのブランチへ自動でマージされる（main は変えない）。
    /// 幹への直接のマージを許さない Project では幹に当てられない。レビュー待ちのブランチはレビュー対応だけ受ける
    #[test]
    fn epic_on_a_feature_branch_merges_into_it() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, false);
        let (f, text) = ccc2_mcp::features::create_feature(&board, &p, "feat/chat", None).unwrap();
        assert!(text.contains("分岐元 main"), "{text}");
        assert_eq!(
            f.parent_id,
            Some(board.project_feature(p.id, "main").unwrap().unwrap().id)
        );
        let p = board.get_project(p.id).unwrap();
        // 幹には当てられない（許さない Project）
        let mk = |feature: Option<&str>| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(p.id),
            base_branch: feature.map(str::to_string),
            ..NewEpic::new("作業", "g")
        };
        let e = board
            .create_epic(&mk(Some("main")))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("直接のマージを許していません") && e.contains("feat/chat"),
            "{e}"
        );
        // 対象ブランチを省くと断る（Main session が毎回決める。許さない Project では幹にならない）
        let e = board.create_epic(&mk(None)).unwrap_err().to_string();
        assert!(e.contains("人間に聞き"), "{e}");
        let main_before = git(&repo, &["rev-parse", "main"]);
        let ep = run_epic(&board, &paths, mk(Some("feat/chat")), Some(&p), |wd| {
            std::fs::write(wd.join("a.txt"), "1\nchat\n").unwrap()
        });
        assert_eq!(ep.base_branch.as_deref(), Some("feat/chat"));
        let c = board.list_changes().unwrap()[0].clone();
        assert_eq!(merge_change_of(&board, &paths, &c).unwrap(), "feat/chat");
        assert_eq!(git(&repo, &["show", "feat/chat:a.txt"]), "1\nchat\n");
        assert_eq!(
            git(&repo, &["rev-parse", "main"]),
            main_before,
            "main は変えない"
        );

        // PR に出した（凍結）: 新しい Epic は断り、レビュー対応だけ受ける
        let f = board.get_feature(f.id).unwrap();
        ccc2_mcp::features::mark_in_review(&board, &p, &f).unwrap();
        let e = board
            .create_epic(&mk(Some("feat/chat")))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("レビュー待ち") && e.contains("feature_create(parent=feat/chat)"),
            "{e}"
        );
        let fix = board
            .create_epic(&NewEpic {
                review_fix: true,
                ..mk(Some("feat/chat"))
            })
            .unwrap();
        assert!(fix.review_fix);
        // hold の Epic の成果は、マージの確認待ちになり、人間が決めてからマージする
        let held = run_epic(
            &board,
            &paths,
            NewEpic {
                hold: true,
                review_fix: true,
                ..mk(Some("feat/chat"))
            },
            Some(&p),
            |wd| std::fs::write(wd.join("sub/x.txt"), "x\nreview\n").unwrap(),
        );
        let hc = board
            .list_changes()
            .unwrap()
            .into_iter()
            .find(|c| c.epic_id == Some(held.id))
            .unwrap();
        assert_eq!(hc.state, ChangeState::Held);
        assert!(
            merge_now(&board, &paths).is_empty(),
            "確認待ちはマージしない"
        );
        board.approve_change(hc.id, "human").unwrap();
        let texts = merge_now(&board, &paths);
        assert_eq!(board.get_change(hc.id).unwrap().state, ChangeState::Merged);
        assert!(
            texts.iter().any(|t| t.contains("push して PR を更新")),
            "凍結中のブランチへのマージは push を促す: {texts:?}"
        );
    }

    /// PR に出したブランチ P が main に squash でマージされた後、その上に積んだ C を main の上に載せ替える。
    /// マージされたと分かったら自動で確定する。P に残った Epic は後継の C へ付け替える
    #[test]
    fn stacked_branch_is_restacked_after_the_pr_is_squash_merged() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, false);
        let (pf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/p", None).unwrap();
        let p = board.get_project(p.id).unwrap();
        let mk = |title: &str, feature: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(p.id),
            base_branch: Some(feature.into()),
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("P の作業", "feat/p"), Some(&p), |wd| {
            std::fs::write(wd.join("a.txt"), "1\np\n").unwrap()
        });
        merge_now(&board, &paths);
        // PR に出し、子のフィーチャーブランチを作って次の作業を積む
        ccc2_mcp::features::mark_in_review(&board, &p, &board.get_feature(pf.id).unwrap()).unwrap();
        let (cf, _) =
            ccc2_mcp::features::create_feature(&board, &p, "feat/c", Some("feat/p")).unwrap();
        assert_eq!(
            cf.fork_rev,
            Some(git(&repo, &["rev-parse", "feat/p"]).trim().to_string())
        );
        run_epic(&board, &paths, mk("C の作業", "feat/c"), Some(&p), |wd| {
            std::fs::write(wd.join("c.txt"), "c\n").unwrap()
        });
        merge_now(&board, &paths);
        // P に、まだ動いている Epic が残っている（レビュー対応）
        let left = board
            .create_epic(&NewEpic {
                review_fix: true,
                ..mk("P の直し", "feat/p")
            })
            .unwrap();
        // 人間が main に squash でマージし、手元の main を最新にした（ccc2 は fetch しない）
        git(&repo, &["merge", "-q", "--squash", "feat/p"]);
        git(&repo, &["commit", "-q", "-m", "P (#19)"]);
        // マージされたと分かったら、自動で確定する（後継は子が 1 つなのでその子）
        let texts = ccc2_mcp::features::detect_merged(&board).unwrap();
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].contains("自動で確定しました"), "{}", texts[0]);
        assert!(texts[0].contains("feat/c に付け替えました"), "{}", texts[0]);
        assert!(
            ccc2_mcp::features::detect_merged(&board)
                .unwrap()
                .is_empty(),
            "1 度だけ"
        );
        let m = board
            .recent_messages(5)
            .unwrap()
            .into_iter()
            .find(|m| m.body.contains("マージ済みにしました"))
            .unwrap();
        assert!(m.notify_main != 0, "Main session に知らせる");
        let pf = board.get_feature(pf.id).unwrap();
        assert_eq!(pf.state, FeatureState::Merged);
        assert_eq!(
            pf.merged_rev,
            Some(git(&repo, &["rev-parse", "feat/p"]).trim().to_string())
        );
        assert_eq!(
            board.get_epic(left.id).unwrap().base_branch.as_deref(),
            Some("feat/c"),
            "残っていた Epic は後継へ"
        );
        // 載せ替えはオーケストレーターが頼みを受けて行う
        let reqs = board
            .list_meta(ccc2_mcp::features::RESTACK_REQUEST)
            .unwrap();
        assert_eq!(reqs.len(), 1);
        let cf = board.get_feature(cf.id).unwrap();
        assert_eq!(cf.parent_id, pf.parent_id, "分岐元は main に");
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(!r.retry);
        assert!(r.texts[0].contains("載せ替えました"), "{:?}", r.texts);
        // C のコミットだけが main の上に載る（P のコミットは squash で main に入っているので重ねない）
        let only_c = git(&repo, &["log", "--format=%s", "main..feat/c"]);
        assert_eq!(only_c.lines().count(), 1, "{only_c}");
        assert_eq!(git(&repo, &["show", "feat/c:a.txt"]), "1\np\n");
        assert_eq!(git(&repo, &["show", "feat/c:c.txt"]), "c\n");
        let cf = board.get_feature(cf.id).unwrap();
        assert_eq!(
            cf.fork_rev,
            Some(git(&repo, &["rev-parse", "main"]).trim().to_string())
        );
        // 載せ替えた後も、C に当てた Epic の成果は C へマージできる
        let after = run_epic(&board, &paths, mk("C の続き", "feat/c"), Some(&p), |wd| {
            std::fs::write(wd.join("c.txt"), "c\nmore\n").unwrap()
        });
        let c = board
            .list_changes()
            .unwrap()
            .into_iter()
            .find(|c| c.epic_id == Some(after.id))
            .unwrap();
        assert_eq!(merge_change_of(&board, &paths, &c).unwrap(), "feat/c");
    }

    /// 完了条件 2（Epic #118）: 2 つのアカウント（別々の board.db・別々の保存場所）が、同じ手元の clone の同じフィーチャーブランチへ
    /// 続けてマージしても、片方の成果が消えたり二重に入ったりしない。片方のテストの間にもう片方が当て先を進めたら、今の先頭の上に積み直す。
    /// マージの確定と載せ替えは、片方が行えばもう片方は印を読んで追う（二重に行わない）
    #[test]
    fn two_accounts_merge_into_the_same_feature_branch() {
        let (t, repo, a, paths_a) = setup();
        a.set_meta("board_id", "aaaaaa").unwrap();
        let b = Board::open_in_memory().unwrap();
        b.set_meta("board_id", "bbbbbb").unwrap();
        let paths_b = Paths {
            dir: canonical(t.path()).join("acct-b"),
        };
        let pa = project_in(&a, &repo, false);
        let pb = project_in(&b, &repo, false);
        // B はマージの前のテストを流す（その間に A が当て先を進める）
        b.set_project_branching(pb.id, Some("main"), false, PrMergeMethod::Squash, "true")
            .unwrap();
        let pb = b.get_project(pb.id).unwrap();
        ccc2_mcp::features::create_feature(&a, &pa, "feat/chat", None).unwrap();
        // B は起動の処理（見回り）で印を読んで、同じブランチを知る
        adopt_features(&b);
        let fb = b.project_feature(pb.id, "feat/chat").unwrap().unwrap();
        assert_eq!(fb.state, FeatureState::Open);
        let mk = |p: &Project, title: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(p.id),
            base_branch: Some("feat/chat".into()),
            ..NewEpic::new(title, "g")
        };
        let ea = run_epic(&a, &paths_a, mk(&pa, "A の作業"), Some(&pa), |wd| {
            std::fs::write(wd.join("a.txt"), "1\nfrom-a\n").unwrap()
        });
        let eb = run_epic(&b, &paths_b, mk(&pb, "B の作業"), Some(&pb), |wd| {
            std::fs::write(wd.join("sub/x.txt"), "x\nfrom-b\n").unwrap()
        });
        let fork = git(&repo, &["rev-parse", "feat/chat"]).trim().to_string();
        // B: 積み直してテストを流し始める（まだ進めない）
        let mut qb = MergeQueue::default();
        assert!(process_merge_queue(&b, &paths_b, &mut qb).is_empty());
        assert_eq!(qb.running.len(), 1);
        // A: その間に同じ当て先へマージする
        let ca = a.list_changes().unwrap()[0].clone();
        assert_eq!(merge_change_of(&a, &paths_a, &ca).unwrap(), "feat/chat");
        // B: テストが終わって進めようとすると、当て先が動いているので、今の先頭の上に積み直してやり直す
        let t0 = std::time::Instant::now();
        let cb = b.list_changes().unwrap()[0].clone();
        while b.get_change(cb.id).unwrap().state != ChangeState::Merged
            && t0.elapsed() < std::time::Duration::from_secs(60)
        {
            std::thread::sleep(std::time::Duration::from_millis(100));
            process_merge_queue(&b, &paths_b, &mut qb);
        }
        assert_eq!(b.get_change(cb.id).unwrap().state, ChangeState::Merged);
        // 両方の成果が入っていて、二重には入っていない
        assert_eq!(git(&repo, &["show", "feat/chat:a.txt"]), "1\nfrom-a\n");
        assert_eq!(git(&repo, &["show", "feat/chat:sub/x.txt"]), "x\nfrom-b\n");
        let log = git(
            &repo,
            &["log", "--format=%B", &format!("{fork}..feat/chat")],
        );
        let trailers: Vec<&str> = log
            .lines()
            .filter(|l| l.starts_with("Ccc-Change: "))
            .collect();
        assert_eq!(trailers.len(), 2, "{log}");
        assert_ne!(trailers[0], trailers[1]);
        assert_eq!(
            git(
                &repo,
                &["rev-list", "--count", &format!("{fork}..feat/chat")]
            )
            .trim(),
            "2"
        );
        // もう一度回しても何も起きない
        assert!(merge_now(&a, &paths_a).is_empty());
        assert!(merge_now(&b, &paths_b).is_empty());
        let _ = (ea, eb);

        // 子を作って、feat/chat が main に squash でマージされる
        ccc2_mcp::features::create_feature(&b, &pb, "feat/next", Some("feat/chat")).unwrap();
        git(&repo, &["checkout", "-q", "feat/next"]);
        std::fs::write(repo.join("n.txt"), "n\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "next"]);
        git(&repo, &["checkout", "-q", "main"]);
        git(&repo, &["merge", "-q", "--squash", "feat/chat"]);
        git(&repo, &["commit", "-q", "-m", "chat (#7)"]);
        // A が気づいて確定し、子を載せ替える
        let got = ccc2_mcp::features::detect_merged(&a).unwrap();
        assert!(got.iter().any(|t| t.contains("自動で確定")), "{got:?}");
        let na = a.project_feature(pa.id, "feat/next").unwrap().unwrap();
        let r = ccc2_mcp::features::restack(&a, &na).unwrap();
        assert!(
            r.texts.iter().any(|t| t.contains("載せ替えました")),
            "{r:?}"
        );
        let head_after_a = git(&repo, &["rev-parse", "feat/next"]);
        // B は確定し直さず、載せ替えも二重に行わない（印の分岐の時点を読んで、もう最新だと分かる）
        let got = ccc2_mcp::features::detect_merged(&b).unwrap();
        assert!(!got.iter().any(|t| t.contains("自動で確定")), "{got:?}");
        let nb = b.project_feature(pb.id, "feat/next").unwrap().unwrap();
        assert_eq!(b.get_feature(nb.parent_id.unwrap()).unwrap().name, "main");
        let r = ccc2_mcp::features::restack(&b, &nb).unwrap();
        assert!(r.texts.is_empty(), "{r:?}");
        assert_eq!(git(&repo, &["rev-parse", "feat/next"]), head_after_a);
        assert_eq!(
            git(&repo, &["log", "--format=%s", "main..feat/next"]).trim(),
            "next",
            "子のコミットは 1 回だけ載る"
        );
        let fa = a.project_feature(pa.id, "feat/chat").unwrap().unwrap();
        let fb = b.project_feature(pb.id, "feat/chat").unwrap().unwrap();
        assert_eq!(
            (fa.state, fb.state),
            (FeatureState::Merged, FeatureState::Merged)
        );
    }

    /// 載せ替えで衝突したら、何も変えずに印を付け、直しの Epic を自動で起こす。直しの Epic を閉じると、
    /// フィーチャーブランチをその結果に動かして印を消す
    #[test]
    fn restack_conflict_is_fixed_by_an_automatic_epic() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        let (pf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/p", None).unwrap();
        // P と C と main が同じ行を変える
        git(&repo, &["checkout", "-q", "feat/p"]);
        std::fs::write(repo.join("a.txt"), "p\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "p"]);
        git(&repo, &["checkout", "-q", "main"]);
        ccc2_mcp::features::mark_in_review(&board, &p, &board.get_feature(pf.id).unwrap()).unwrap();
        let (cf, _) =
            ccc2_mcp::features::create_feature(&board, &p, "feat/c", Some("feat/p")).unwrap();
        git(&repo, &["checkout", "-q", "feat/c"]);
        std::fs::write(repo.join("a.txt"), "p\nc\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "c"]);
        git(&repo, &["checkout", "-q", "main"]);
        // main 側では P の変更を書き換えて入れた（squash の後に同じ行を直した）
        std::fs::write(repo.join("a.txt"), "P!\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "P (#1) edited"]);
        let pf = board.get_feature(pf.id).unwrap();
        ccc2_mcp::features::confirm_merged(&board, &p, &pf, None, true, "human").unwrap();
        let before = git(&repo, &["rev-parse", "feat/c"]);
        let cf = board.get_feature(cf.id).unwrap();
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(r.texts[0].contains("衝突"), "{:?}", r.texts);
        assert_eq!(git(&repo, &["rev-parse", "feat/c"]), before, "何も変えない");
        assert!(board.get_feature(cf.id).unwrap().conflict.is_some());
        let fix = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("restack:{}", cf.id).as_str()))
            .expect("直しの Epic を自動で起こす");
        // 直しの worktree: main の先頭から、C のコミットを積む途中
        let notes = assign_worktree(&board, &paths, &fix, Some(&p)).unwrap();
        assert!(
            notes.iter().any(|n| n.contains("cherry-pick の途中")),
            "{notes:?}"
        );
        let fix = board.get_epic(fix.id).unwrap();
        let wd = PathBuf::from(fix.workdir.as_deref().unwrap());
        std::fs::write(wd.join("a.txt"), "P!\nc\n").unwrap();
        git(&wd, &["add", "-A"]);
        git(
            &wd,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        );
        board.set_epic_state(fix.id, EpicState::Done).unwrap();
        let text = register_change(&board, &board.get_epic(fix.id).unwrap())
            .unwrap()
            .unwrap();
        assert!(text.contains("feat/c を動かしました"), "{text}");
        assert_eq!(git(&repo, &["show", "feat/c:a.txt"]), "P!\nc\n");
        assert_eq!(
            git(&repo, &["rev-parse", "feat/c^"]),
            git(&repo, &["rev-parse", "main"])
        );
        assert!(board.get_feature(cf.id).unwrap().conflict.is_none());
        assert!(
            board.list_changes().unwrap().is_empty(),
            "直しは成果として記録しない"
        );
    }

    /// 直しの Epic を閉じたとき、ブランチが人間の作業ディレクトリで開かれていて結果を入れられなかった。
    /// 結果は残り、切り替えのコマンドを知らせる。頼み直し（feature_restack）でも、作業ディレクトリが空いた後の
    /// 自動の見回りでも、前の解消の結果を入れ、同じ衝突の直しの Epic をもう一度起こさない
    #[test]
    fn restack_fix_result_is_kept_while_the_branch_is_open_and_applied_later() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        let (cf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/c", None).unwrap();
        git(&repo, &["checkout", "-q", "feat/c"]);
        std::fs::write(repo.join("a.txt"), "c\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "c"]);
        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("a.txt"), "main\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "main (#1)"]);
        let cf = board.get_feature(cf.id).unwrap();
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(r.texts[0].contains("衝突"), "{:?}", r.texts);
        let fixes = |b: &Board| {
            b.list_epics()
                .unwrap()
                .into_iter()
                .filter(|e| e.base.as_deref() == Some(format!("restack:{}", cf.id).as_str()))
                .count()
        };
        let fix = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("restack:{}", cf.id).as_str()))
            .unwrap();
        assign_worktree(&board, &paths, &fix, Some(&p)).unwrap();
        let fix = board.get_epic(fix.id).unwrap();
        let wd = PathBuf::from(fix.workdir.as_deref().unwrap());
        std::fs::write(wd.join("a.txt"), "main\nc\n").unwrap();
        git(&wd, &["add", "-A"]);
        git(
            &wd,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        );
        // 人間が本体の作業ディレクトリで feat/c を開いた
        git(&repo, &["checkout", "-q", "feat/c"]);
        let before = git(&repo, &["rev-parse", "feat/c"]);
        board.set_epic_state(fix.id, EpicState::Done).unwrap();
        let err = register_change(&board, &board.get_epic(fix.id).unwrap()).unwrap_err();
        assert!(
            err.contains("git -C") && err.contains("switch main"),
            "{err}"
        );
        assert!(err.contains("自動でこの結果に動かします"), "{err}");
        assert_eq!(
            git(&repo, &["rev-parse", "feat/c"]),
            before,
            "開いているブランチは動かさない"
        );
        assert!(ccc2_mcp::features::pending_result(&board, cf.id).is_some());
        // 直しの Epic のブランチを片付けても、結果は ref に残っている
        let (_, kept, _) = ccc2_mcp::features::pending_result(&board, cf.id).unwrap();
        // 開いているあいだの頼み直し: 載せ替え直さず、待つ（直しの Epic を増やさない）
        let cf = board.get_feature(cf.id).unwrap();
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(r.retry, "{:?}", r.texts);
        assert_eq!(fixes(&board), 1);
        // 人間がほかのブランチに切り替えた → 頼みを見回ると、前の解消の結果を入れる
        git(&repo, &["checkout", "-q", "main"]);
        assert!(
            board
                .get_meta(&format!("{}{}", ccc2_mcp::features::RESTACK_REQUEST, cf.id))
                .unwrap()
                .is_some(),
            "空くまで頼みを残している"
        );
        let r = ccc2_mcp::features::restack(&board, &board.get_feature(cf.id).unwrap()).unwrap();
        assert!(!r.retry);
        assert!(
            r.texts
                .iter()
                .any(|t| t.contains(&format!("Epic #{} で解消した結果", fix.id))),
            "{:?}",
            r.texts
        );
        assert_eq!(git(&repo, &["rev-parse", "feat/c"]).trim(), kept);
        assert_eq!(git(&repo, &["show", "feat/c:a.txt"]).trim(), "main\nc");
        assert!(board.get_feature(cf.id).unwrap().conflict.is_none());
        assert!(ccc2_mcp::features::pending_result(&board, cf.id).is_none());
        assert_eq!(fixes(&board), 1, "同じ衝突の直しの Epic を二度起こさない");
    }

    /// 分岐元が GitHub でマージされ、手元の main を進められなかった（手元に GitHub に無いコミットがある）とき、
    /// 取ってきた main の先頭の上への載せ替えで衝突したら、直しの Epic の worktree と基準もその先頭にする。
    /// 閉じた後の結果は、手元の main が古いままでも、マージ済みの PR の中身（取ってきた main）を含む
    #[test]
    fn restack_fix_uses_the_fetched_trunk_when_local_trunk_was_not_advanced() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        let (pf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/p", None).unwrap();
        git(&repo, &["checkout", "-q", "feat/p"]);
        std::fs::write(repo.join("a.txt"), "p\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "p"]);
        git(&repo, &["checkout", "-q", "main"]);
        ccc2_mcp::features::mark_in_review(&board, &p, &board.get_feature(pf.id).unwrap()).unwrap();
        let (cf, _) =
            ccc2_mcp::features::create_feature(&board, &p, "feat/c", Some("feat/p")).unwrap();
        git(&repo, &["checkout", "-q", "feat/c"]);
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&repo, &["add", "c.txt"]);
        git(&repo, &["commit", "-q", "-m", "c"]);
        // GitHub の main: P を squash でマージし、その後に別の人が c.txt を足した（取ってきたものとして refs/ccc/… に置く）
        git(&repo, &["checkout", "-q", "-b", "gh-tmp", "main"]);
        git(&repo, &["merge", "-q", "--squash", "feat/p"]);
        git(&repo, &["commit", "-q", "-m", "P (#1)"]);
        std::fs::write(repo.join("c.txt"), "x\n").unwrap();
        git(&repo, &["add", "c.txt"]);
        git(&repo, &["commit", "-q", "-m", "x"]);
        let remote = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let fetched = "refs/ccc/test/github/main";
        git(&repo, &["update-ref", fetched, &remote]);
        git(&repo, &["checkout", "-q", "main"]);
        git(&repo, &["branch", "-q", "-D", "gh-tmp"]);
        // 手元の main には GitHub に無いコミットがある（前に進めるだけでは済まない）
        std::fs::write(repo.join("m.txt"), "m\n").unwrap();
        git(&repo, &["add", "m.txt"]);
        git(&repo, &["commit", "-q", "-m", "local only"]);
        let local_main = git(&repo, &["rev-parse", "main"]);
        let pf = board.get_feature(pf.id).unwrap();
        let (_, not_advanced) =
            ccc2_mcp::features::confirm_merged_fetched(&board, &p, &pf, fetched, "ccc").unwrap();
        assert!(not_advanced.unwrap().contains("GitHub に無いコミット"));
        assert_eq!(
            git(&repo, &["rev-parse", "main"]),
            local_main,
            "手元の main に触れない"
        );
        let cf = board.get_feature(cf.id).unwrap();
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(
            r.texts[0].contains("GitHub から取ってきた main の先頭") && r.texts[0].contains("衝突"),
            "{:?}",
            r.texts
        );
        let fix = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("restack:{}", cf.id).as_str()))
            .expect("直しの Epic を自動で起こす");
        assert!(
            fix.goal
                .contains("GitHub から ccc2 が取ってきた main の先頭"),
            "{}",
            fix.goal
        );
        let notes = assign_worktree(&board, &paths, &fix, Some(&p)).unwrap();
        assert!(
            notes.iter().any(|n| n.contains("cherry-pick の途中")),
            "{notes:?}"
        );
        let fix = board.get_epic(fix.id).unwrap();
        // 直しの基準は取ってきた main の先頭
        assert_eq!(fix.base_rev.as_deref(), Some(remote.as_str()));
        let wd = PathBuf::from(fix.workdir.as_deref().unwrap());
        std::fs::write(wd.join("c.txt"), "x\nc\n").unwrap();
        git(&wd, &["add", "-A"]);
        git(
            &wd,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        );
        board.set_epic_state(fix.id, EpicState::Done).unwrap();
        let text = register_change(&board, &board.get_epic(fix.id).unwrap())
            .unwrap()
            .unwrap();
        assert!(text.contains("feat/c を動かしました"), "{text}");
        // 手元の main は古いままでも、feat/c はマージ済みの PR の中身（取ってきた main）の上にある
        assert_eq!(git(&repo, &["rev-parse", "feat/c^"]).trim(), remote);
        assert_eq!(git(&repo, &["show", "feat/c:c.txt"]).trim(), "x\nc");
        // マージ済みの PR の中身（P）が抜けていない
        assert_eq!(git(&repo, &["show", "feat/c:a.txt"]).trim(), "p");
        assert_eq!(git(&repo, &["rev-parse", "main"]), local_main);
        let cf = board.get_feature(cf.id).unwrap();
        assert_eq!(cf.fork_rev.as_deref(), Some(remote.as_str()));
        assert!(cf.conflict.is_none());
        assert!(
            board
                .get_meta(&format!("{}{}", ccc2_mcp::features::RESTACK_ONTO, cf.id))
                .unwrap()
                .is_none()
        );
    }

    /// マージのコミットを持つブランチ（C がほかのブランチ feat/other と main を取り込んだ）の載せ替えで衝突したときも、
    /// 直しの Epic の準備は first-parent のコミットだけを積む（マージのコミットは第 1 親からの差分）。
    /// 閉じた後の結果には、取り込んだ feat/other が祖先に残る（main を取り込んだマージは、当て先から入っているので落ちる）
    #[test]
    fn restack_fix_keeps_imported_parents_of_merge_commits() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        let (pf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/p", None).unwrap();
        git(&repo, &["checkout", "-q", "feat/p"]);
        std::fs::write(repo.join("a.txt"), "p\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "p"]);
        git(&repo, &["checkout", "-q", "main"]);
        ccc2_mcp::features::mark_in_review(&board, &p, &board.get_feature(pf.id).unwrap()).unwrap();
        let (cf, _) =
            ccc2_mcp::features::create_feature(&board, &p, "feat/c", Some("feat/p")).unwrap();
        // ccc2 の外のブランチ（取り込む側）
        git(&repo, &["checkout", "-q", "-b", "feat/other", "main"]);
        std::fs::write(repo.join("o.txt"), "o\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "other"]);
        let other = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        // main に P と関係しない変更（C が取り込む）
        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("m.txt"), "m\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "main work"]);
        // C: P と同じ行を変え、feat/other と main を取り込み、もう 1 つ積む
        git(&repo, &["checkout", "-q", "feat/c"]);
        std::fs::write(repo.join("a.txt"), "p\nc\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "c"]);
        git(
            &repo,
            &[
                "merge",
                "-q",
                "--no-ff",
                "-m",
                "Merge feat/other",
                "feat/other",
            ],
        );
        git(
            &repo,
            &["merge", "-q", "--no-ff", "-m", "Merge main", "main"],
        );
        std::fs::write(repo.join("c2.txt"), "c2\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "c2"]);
        git(&repo, &["checkout", "-q", "main"]);
        // main 側では P の変更を書き換えて入れた（squash の後に同じ行を直した）
        std::fs::write(repo.join("a.txt"), "P!\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "P (#1) edited"]);
        let pf = board.get_feature(pf.id).unwrap();
        ccc2_mcp::features::confirm_merged(&board, &p, &pf, None, true, "human").unwrap();
        let cf = board.get_feature(cf.id).unwrap();
        let r = ccc2_mcp::features::restack(&board, &cf).unwrap();
        assert!(r.texts[0].contains("衝突"), "{:?}", r.texts);
        let fix = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("restack:{}", cf.id).as_str()))
            .expect("直しの Epic を自動で起こす");
        let notes = assign_worktree(&board, &paths, &fix, Some(&p)).unwrap();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("cherry-pick の途中") && n.contains("a.txt")),
            "{notes:?}"
        );
        let fix = board.get_epic(fix.id).unwrap();
        let wd = PathBuf::from(fix.workdir.as_deref().unwrap());
        std::fs::write(wd.join("a.txt"), "P!\nc\n").unwrap();
        git(&wd, &["add", "-A"]);
        git(
            &wd,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        );
        board.set_epic_state(fix.id, EpicState::Done).unwrap();
        let text = register_change(&board, &board.get_epic(fix.id).unwrap())
            .unwrap()
            .unwrap();
        assert!(text.contains("feat/c を動かしました"), "{text}");
        // 中身: 解消した a.txt・取り込んだ o.txt と m.txt・後の c2.txt
        assert_eq!(git(&repo, &["show", "feat/c:a.txt"]), "P!\nc\n");
        assert_eq!(git(&repo, &["show", "feat/c:o.txt"]), "o\n");
        assert_eq!(git(&repo, &["show", "feat/c:c2.txt"]), "c2\n");
        // first-parent は main の先頭から c・feat/other の取り込み・c2（取り込んだ側のコミットは個別に積まない。
        // main を取り込んだマージは、積むと空になる（当て先から入っている）ので落ちる）
        assert_eq!(
            git(
                &repo,
                &["log", "--first-parent", "--format=%s", "main..feat/c"]
            )
            .trim(),
            "c2\nMerge feat/other\nc"
        );
        // 取り込んだ feat/other は祖先に残る（コミットはそのまま）
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["merge-base", "--is-ancestor", &other, "feat/c"])
                .status()
                .unwrap()
                .success(),
            "取り込んだ側が祖先に残る"
        );
        let parents = git(
            &repo,
            &["log", "--first-parent", "--format=%s %p", "main..feat/c"],
        );
        let line = |s: &str| {
            parents
                .lines()
                .find(|l| l.starts_with(s))
                .unwrap()
                .split_whitespace()
                .count()
        };
        assert_eq!(line("Merge feat/other"), 4, "{parents}"); // 件名 2 語 + 親 2 つ
        assert_eq!(line("c2"), 2, "{parents}"); // 件名 1 語 + 親 1 つ
        assert!(board.get_feature(cf.id).unwrap().conflict.is_none());
    }

    /// マージの前のテスト: 積み直した結果で流し、通ればマージ、落ちればマージせずに直しの Epic を起こす
    #[test]
    fn merge_test_gates_the_automatic_merge() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        // a.txt に「bad」があれば落ちるテスト
        board
            .set_project_branching(
                p.id,
                Some("main"),
                true,
                PrMergeMethod::Squash,
                "grep -q ok a.txt",
            )
            .unwrap();
        let p = board.get_project(p.id).unwrap();
        let mk = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(p.id),
            ..NewEpic::new(title, "g")
        };
        let good = run_epic(&board, &paths, mk("通る"), Some(&p), |wd| {
            std::fs::write(wd.join("a.txt"), "ok\n").unwrap()
        });
        let texts = merge_now(&board, &paths);
        assert!(
            texts.iter().any(|t| t.contains("テストは通りました")),
            "{texts:?}"
        );
        assert_eq!(git(&repo, &["show", "main:a.txt"]), "ok\n");
        let _ = good;
        let before = git(&repo, &["rev-parse", "main"]);
        let bad = run_epic(&board, &paths, mk("落ちる"), Some(&p), |wd| {
            std::fs::write(wd.join("a.txt"), "bad\n").unwrap()
        });
        let texts = merge_now(&board, &paths);
        assert_eq!(
            git(&repo, &["rev-parse", "main"]),
            before,
            "落ちたらマージしない"
        );
        let c = board
            .list_changes()
            .unwrap()
            .into_iter()
            .find(|c| c.epic_id == Some(bad.id))
            .unwrap();
        assert!(
            c.blocked
                .as_deref()
                .is_some_and(|b| b.starts_with("テストの失敗")),
            "{:?}",
            c.blocked
        );
        assert!(texts.iter().any(|t| t.contains("直しの Epic")), "{texts:?}");
        assert!(board.list_epics().unwrap().iter().any(|e| e.base.as_deref()
            == Some(format!("resolve:{}", c.id).as_str())
            && e.goal.contains("テストが落ちました")));
        assert!(
            Repo { root: repo.clone() }
                .worktrees()
                .unwrap()
                .iter()
                .all(|w| !w.path.to_string_lossy().contains("/checks/")),
            "テストの worktree は消す"
        );
    }

    /// まだ Main session に送っていない知らせを、送るときの形（compose_notification）にして既読にする。
    fn take_main_notification(board: &Board) -> String {
        let pending = board.pending_main_notifications().unwrap();
        let text = crate::orchestrator::compose_notification(board, &pending);
        let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
        board.mark_main_notified(&ids).unwrap();
        text
    }

    /// 自動のマージが済んだら、Main session に Epic・Change・当て先・先頭のコミット（とテストの結果）が届く。
    /// 完了の報告（epic_close を促すもの）と取り違えない（#106 の後に、本文が落ちて届かなくなっていた）
    #[test]
    fn automatic_merge_notifies_main_with_epic_change_branch_and_head() {
        let (_t, repo, board, paths) = setup();
        let p = project_in(&board, &repo, true);
        board
            .set_project_branching(p.id, Some("main"), true, PrMergeMethod::Squash, "true")
            .unwrap();
        let p = board.get_project(p.id).unwrap();
        let (f, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/notice", None).unwrap();
        let e = run_epic(
            &board,
            &paths,
            NewEpic {
                cwd: repo.display().to_string(),
                project_id: Some(p.id),
                base_branch: Some(f.name),
                ..NewEpic::new("知らせの確認", "g")
            },
            Some(&p),
            |wd| std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap(),
        );
        // 記録しただけでは知らせない
        let _ = take_main_notification(&board);
        merge_now(&board, &paths);
        let c = board.list_changes().unwrap()[0].clone();
        assert_eq!(c.state, ChangeState::Merged);
        let head = git(&repo, &["rev-parse", "feat/notice"]);
        let text = take_main_notification(&board);
        let line = text.lines().nth(1).unwrap_or_default();
        assert!(line.contains(&format!("Epic #{}", e.id)), "{text}");
        assert!(line.contains(&format!("Change #{}", c.id)), "{text}");
        assert!(line.contains("feat/notice にマージしました"), "{text}");
        assert!(line.contains(&head[..10]), "{text}");
        assert!(line.contains("マージの前のテストは通りました"), "{text}");
        assert!(
            !text.contains("完了の報告") && !text.contains("epic_close"),
            "完了の報告と取り違えない: {text}"
        );
        assert_eq!(text.lines().count(), 2, "知らせは 1 件: {text}");
    }

    /// 当て先を開いている作業ディレクトリに未コミットの変更があると、何も変えずに待つ（1 度だけ知らせる）。
    /// 片付けば自動でマージする
    #[test]
    fn dirty_target_waits_and_merges_after_cleanup() {
        let (_t, repo, board, paths) = setup();
        let new = NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new("追記", "g")
        };
        run_epic(&board, &paths, new, None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap()
        });
        let c = board.list_changes().unwrap()[0].clone();
        std::fs::write(repo.join("sub/x.txt"), "human editing\n").unwrap();
        let mut q = MergeQueue::default();
        let texts = process_merge_queue(&board, &paths, &mut q);
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].contains("未コミットの変更")
                && texts[0].contains("衝突ではありません")
                && texts[0].contains("sub/x.txt"),
            "{}",
            texts[0]
        );
        let c2 = board.get_change(c.id).unwrap();
        assert!(c2.conflict.is_none());
        assert_eq!(c2.state, ChangeState::Stacked);
        // すぐには試し直さない・知らせ直さない
        assert!(process_merge_queue(&board, &paths, &mut q).is_empty());
        // 片付けると、次の試しでマージする
        git(&repo, &["checkout", "--", "sub/x.txt"]);
        q.dirty_at.clear();
        let texts = process_merge_queue(&board, &paths, &mut q);
        assert!(
            texts.iter().any(|t| t.contains("マージしました")),
            "{texts:?}"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "1\n2\n"
        );
    }

    /// 今あるデータからの移り: Epic の基準のブランチを幹とフィーチャーブランチに当てはめ、1 度だけ知らせる
    #[test]
    fn existing_base_branches_become_feature_branches() {
        let (_t, repo, board, _paths) = setup();
        git(&repo, &["branch", "feat/old"]);
        let p = board
            .create_project(&NewProject {
                name: "web".into(),
                dir: repo.display().to_string(),
                ..Default::default()
            })
            .unwrap();
        for (title, b) in [("一", "main"), ("二", "feat/old"), ("三", "feat/gone")] {
            let e = board
                .create_epic(&NewEpic {
                    cwd: repo.display().to_string(),
                    project_id: Some(p.id),
                    base_branch: Some(b.into()),
                    ..NewEpic::new(title, "g")
                })
                .unwrap();
            let _ = e;
        }
        board.set_meta("features.migrated_notice", "0").unwrap();
        let texts = adopt_features(&board);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("フィーチャーブランチ管理に切り替えました")),
            "{texts:?}"
        );
        let p = board.get_project(p.id).unwrap();
        assert_eq!(p.trunk.as_deref(), Some("main"));
        assert!(p.trunk_merge, "移行では今の動きのまま（許す）");
        let fs = board.project_features(p.id).unwrap();
        let state = |n: &str| fs.iter().find(|f| f.name == n).map(|f| (f.kind, f.state));
        assert_eq!(
            state("main"),
            Some((FeatureKind::Trunk, FeatureState::Open))
        );
        assert_eq!(
            state("feat/old"),
            Some((FeatureKind::Feature, FeatureState::Open))
        );
        assert_eq!(
            state("feat/gone"),
            Some((FeatureKind::Feature, FeatureState::Abandoned))
        );
        // 何度行っても同じ（知らせ直さない）
        assert!(adopt_features(&board).is_empty());
        assert_eq!(board.project_features(p.id).unwrap().len(), 3);
    }

    /// マージされたと分かっても、後継のブランチが決まらない（残った Epic があり、子が 2 つ）ときは確定せず、1 度だけ聞く
    #[test]
    fn merge_detection_asks_when_the_successor_is_unclear() {
        let (_t, repo, board, _paths) = setup();
        let p = project_in(&board, &repo, false);
        let (pf, _) = ccc2_mcp::features::create_feature(&board, &p, "feat/p", None).unwrap();
        git(&repo, &["checkout", "-q", "feat/p"]);
        std::fs::write(repo.join("a.txt"), "p\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "p"]);
        git(&repo, &["checkout", "-q", "main"]);
        let p = board.get_project(p.id).unwrap();
        ccc2_mcp::features::mark_in_review(&board, &p, &board.get_feature(pf.id).unwrap()).unwrap();
        for n in ["feat/x", "feat/y"] {
            ccc2_mcp::features::create_feature(&board, &p, n, Some("feat/p")).unwrap();
        }
        board
            .create_epic(&NewEpic {
                cwd: repo.display().to_string(),
                project_id: Some(p.id),
                base_branch: Some("feat/p".into()),
                review_fix: true,
                ..NewEpic::new("直し", "g")
            })
            .unwrap();
        git(&repo, &["merge", "-q", "--squash", "feat/p"]);
        git(&repo, &["commit", "-q", "-m", "P"]);
        let texts = ccc2_mcp::features::detect_merged(&board).unwrap();
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].contains("自動では確定できませんでした"),
            "{}",
            texts[0]
        );
        assert_eq!(
            board.get_feature(pf.id).unwrap().state,
            FeatureState::InReview
        );
        assert!(
            ccc2_mcp::features::detect_merged(&board)
                .unwrap()
                .is_empty(),
            "1 度だけ"
        );
    }
}
