//! Task Board と変更スタック（ccc2-stack）をつなぐ。
//!
//! Epic ごとに「基準のブランチ」を持つ（`epics.base_branch`。Change も積んだ Epic のものを持つ）。
//! 基準のブランチは worktree の分岐元であり、mode=merge のマージ先・PR 用ブランチの分岐元・統合ツリーの土台でもある。
//! - 既定は、Epic を作ったときの本体の今のブランチ（ccc2 が作られた直後に決めて覚える）
//! - 人間が指定したら、そのブランチ（epic_create の `branch`）
//! - `base=epic:<番号>` なら、その Epic の基準のブランチを受け継ぐ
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

/// 統合ツリーを作ったときの基準のブランチの commit（基準のブランチが進んだかを見るため。リポジトリ・基準のブランチごと）。
fn integ_base_key(repo: &str, base: &str) -> String {
    format!("stack.integ_base:{repo}#{base}")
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

/// Bundle の基準のブランチ（Change はすべて同じ基準のブランチ。違えば理由を返す）。
pub fn bundle_base(board: &Board, b: &Bundle) -> Result<String, String> {
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let mut bases: Vec<String> = b
        .change_ids
        .iter()
        .filter_map(|id| all.iter().find(|c| c.id == *id))
        .map(|c| change_base(board, c))
        .collect();
    bases.sort();
    bases.dedup();
    match bases.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!("Bundle #{} には Change がありません", b.id)),
        many => Err(format!(
            "Bundle #{} の Change の基準のブランチが 1 つではありません（{}）。基準のブランチごとに Bundle を分けてください",
            b.id,
            many.join("・")
        )),
    }
}

/// 画面に出す、Bundle の基準のブランチの名前（分からなければ「?」）。
pub fn bundle_base_name(board: &Board, b: &Bundle) -> String {
    bundle_base(board, b).unwrap_or_else(|_| "?".into())
}

/// 基準のブランチが無いときの説明。
pub fn missing_base_text(base: &str, repo: &str) -> String {
    format!(
        "基準のブランチ {base} がリポジトリ {repo} にありません（PR のマージの後に消されたなど）"
    )
}

/// 基準のブランチがあるか確かめる。無ければ、そのことを Main session に 1 度だけ知らせて false を返す
/// （あれば知らせた印を消し、また無くなったら知らせる）。`changes` はその基準のブランチの、まだ片付いていない Change。
fn check_base(board: &Board, repo: &Repo, base: &str, changes: &[&Change]) -> Result<bool, String> {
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
                        "{}。この基準のブランチの Change {} は、統合ツリーに入れず、Bundle（PR 用ブランチ・マージ）も作れません。ブランチを戻す（本体のリポジトリで git branch {base} <コミット>）か、Change を取り下げて、今のブランチを基準にした新しい Epic でやり直してください。",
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
    let base = match epic.base.as_deref() {
        _ if resolve.is_some() => integration_ref(board, &base_branch),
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
        None | Some("") => base_branch.clone(),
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
    if resolve.is_some() && fresh {
        // 基準のブランチが進んでいれば、その上で衝突を再現させる（古い統合ツリーから始めない）
        rebuild_repo(board, &main.root)?;
    }
    let start = if base == "HEAD" {
        repo_head(&repo)
    } else if resolve.is_some() && main.try_rev(&base).is_none() {
        // 統合ツリーがまだ無い（Change を合わせたことが無い）
        base_branch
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

/// 基準のブランチごとの統合ツリーの参照名（`refs/ccc/<board-id>/integ/<基準のブランチ>`）。
pub fn integration_ref(board: &Board, base: &str) -> String {
    format!(
        "refs/ccc/{}/integ/{base}",
        board.board_id().unwrap_or_else(|_| "board".into())
    )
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
    // 新しく積んだときは Main session にも短く知らせる（次の操作 bundle_propose が分かるように）。
    // 競合の解消で元の Change を更新したときは記録だけ（失敗した Bundle の再挑戦は別に知らせる）
    let (text, notify) = if resolved.is_some() {
        (
            format!(
                "Epic #{} で競合を解消した内容で、Change #{} を更新しました",
                epic.id, c.id
            ),
            false,
        )
    } else {
        (
            format!(
                "Epic #{} の成果を Change #{}（{} コミット）として積みました。bundle_propose(epic_ids=[{}]) で PR にできます",
                epic.id, c.id, commits, epic.id
            ),
            true,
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
    /// 元のリポジトリ（worktree の元）
    main: Repo,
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
        })
        .map_err(|e| e.to_string())?;
    record_change_artifact(board, epic.id, &change)?;
    Ok(Some(Stacked {
        main,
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
        main,
        change: c,
        head,
        ..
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
    rebuild_repo(board, &main.root)?;
    Ok(format!(
        "Epic #{} の区切りの成果を Change #{}「{}」として積みました。bundle_propose(change_ids=[{}]) で PR にできます",
        epic.id, c.id, c.title, c.id
    ))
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

pub fn rebuild_for_epic(board: &Board, epic: &Epic) -> Result<(), String> {
    let Some(wd) = &epic.workdir else {
        return Ok(());
    };
    let wt = Repo::discover(Path::new(wd)).map_err(|e| e.to_string())?;
    rebuild_repo(board, &wt.main_root().map_err(|e| e.to_string())?)
}

/// リポジトリの統合ツリーを、基準のブランチごとに作り直し、衝突の有無を Change に記録する。
/// 基準のブランチが無ければ、その基準のブランチの Change は飛ばして Main session に知らせる（`check_base`）。
pub fn rebuild_repo(board: &Board, root: &Path) -> Result<(), String> {
    let repo = Repo {
        root: root.to_path_buf(),
    };
    let root_s = root.display().to_string();
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let active: Vec<&Change> = all
        .iter()
        .filter(|c| c.repo == root_s && c.state.is_open())
        .collect();
    let mut bases: Vec<String> = active.iter().map(|c| change_base(board, c)).collect();
    bases.sort();
    bases.dedup();
    for base in bases {
        let group: Vec<&Change> = active
            .iter()
            .copied()
            .filter(|c| change_base(board, c) == base)
            .collect();
        if !check_base(board, &repo, &base, &group)? {
            continue;
        }
        let integ = repo
            .build_integration(&base, &items(&group), &integration_ref(board, &base))
            .map_err(|e| e.to_string())?;
        board
            .set_meta(&integ_base_key(&root_s, &base), &integ.base_rev)
            .map_err(|e| e.to_string())?;
        record_conflicts(board, &all, integ.results)?;
    }
    Ok(())
}

/// 統合ツリーを作った結果（衝突したか）を Change に記録し、変わったものを知らせる。
fn record_conflicts(
    board: &Board,
    all: &[Change],
    results: Vec<(i64, std::result::Result<(), Vec<String>>)>,
) -> Result<(), String> {
    for (id, res) in results {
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
                    .add_message(&ccc_msg(c.epic_id, MessageKind::Decision, format!(
                            "Change #{}「{}」は、先に積まれた変更と衝突するため統合ツリーに入れられませんでした（{files}）。change_resolve({}) で解消の Epic を作ってください。",
                            c.id, c.title, c.id
                        )).reference(format!("change:{id}")).notify(true))
                    .map_err(|e| e.to_string())?;
            } else {
                // 先の Change を取り下げた・解消したなどで、衝突が解けた
                let c = board.get_change(id).map_err(|e| e.to_string())?;
                board
                    .add_message(
                        &ccc_msg(
                            c.epic_id,
                            MessageKind::System,
                            format!(
                                "Change #{}「{}」の衝突が解け、統合ツリーに入りました。",
                                c.id, c.title
                            ),
                        )
                        .reference(format!("change:{id}"))
                        .notify(true),
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// 基準のブランチが、統合ツリーを作ったときより進んでいたら作り直す。作り直したリポジトリを返す。
/// （あとからコミットされた分を反映しないと、統合ツリーでは衝突しないのにマージで衝突する、という食い違いが起きる）
/// 基準のブランチが無くなっていれば、作り直して知らせる（`rebuild_repo` が 1 度だけ知らせる）。
pub fn rebuild_if_base_moved(board: &Board) -> Result<Vec<String>, String> {
    let mut pairs: Vec<(String, String)> = board
        .list_changes()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|c| c.state.is_open())
        .map(|c| (c.repo.clone(), change_base(board, &c)))
        .collect();
    pairs.sort();
    pairs.dedup();
    let mut out: Vec<String> = Vec::new();
    for (r, base) in pairs {
        if out.contains(&r) {
            continue;
        }
        let repo = Repo {
            root: PathBuf::from(&r),
        };
        if !repo.root.is_dir() {
            continue;
        }
        let now = if base == "HEAD" || branch_exists(&repo, &base) {
            repo.try_rev(&base)
        } else {
            None
        };
        let built = board
            .get_meta(&integ_base_key(&r, &base))
            .map_err(|e| e.to_string())?;
        let missing_noted = board
            .get_meta(&missing_key(&r, &base))
            .map_err(|e| e.to_string())?
            .is_some();
        let changed = match &now {
            Some(now) => built.as_deref() != Some(now.as_str()) || missing_noted,
            None => !missing_noted,
        };
        if changed {
            rebuild_repo(board, &repo.root)?;
            out.push(r);
        }
    }
    Ok(out)
}

/// 頼まれた統合ツリーの作り直し（Change の取り下げなど）を行う。作り直したリポジトリを返す。
pub fn rebuild_requested(board: &Board) -> Result<Vec<String>, String> {
    let repos = board.take_stack_rebuilds().map_err(|e| e.to_string())?;
    for r in &repos {
        if Path::new(r).is_dir() {
            rebuild_repo(board, Path::new(r))?;
        }
    }
    Ok(repos)
}

/// Bundle に選ばれた、まだ取り込まれていない Change（積んだ順）。
fn bundle_changes(board: &Board, b: &Bundle) -> Result<Vec<Change>, String> {
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let mut chosen: Vec<Change> = Vec::new();
    for id in &b.change_ids {
        let c = all
            .iter()
            .find(|c| c.id == *id)
            .ok_or_else(|| format!("Change #{id} がありません"))?;
        if c.state == ChangeState::Merged {
            continue;
        }
        chosen.push(c.clone());
    }
    chosen.sort_by_key(|c| c.id);
    Ok(chosen)
}

/// Bundle を作れなかった理由。
#[derive(Debug, Clone, PartialEq)]
pub struct BundleError {
    pub kind: BundleFailure,
    pub text: String,
}

impl BundleError {
    fn other(text: impl Into<String>) -> Self {
        BundleError {
            kind: BundleFailure::Other,
            text: text.into(),
        }
    }
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Bundle の Change を基準のブランチの上に積み直せなかったときの理由。
/// - 作り直した統合ツリーで衝突の印が付いた Change が Bundle にあれば、それを挙げて change_resolve を案内する
///   （印を付けたときに `rebuild_repo` が Main session に知らせている）
/// - 印が無ければ、Bundle に入っていない先の Change に依存していることが多いので、それを含めるよう案内する
fn conflict_failure(
    base: &str,
    chosen: &[Change],
    rc: &ccc2_stack::ReplayConflict,
    what: &str,
) -> BundleError {
    let bad: Vec<String> = chosen
        .iter()
        .filter_map(|c| {
            c.conflict
                .as_ref()
                .map(|f| format!("Change #{}「{}」（{f}）", c.id, c.title))
        })
        .collect();
    let text = match chosen.iter().find(|c| c.conflict.is_some()) {
        Some(first) => format!(
            "{base} の今の内容と衝突するため、{what}（何も変えていません）。衝突している Change: {}。change_resolve({}) で競合を解消してから、bundle_retry で同じ Bundle のまま再挑戦してください",
            bad.join("・"),
            first.id
        ),
        None => format!(
            "{base} の上に Bundle の Change だけを積み直すと衝突するため、{what}（何も変えていません）。{rc}。統合ツリーでは衝突していないので、Bundle に入っていない先の Change に依存している可能性があります。その Change も含めて提案し直してください"
        ),
    };
    BundleError {
        kind: BundleFailure::Conflict,
        text,
    }
}

/// Bundle の PR 用ブランチを作る。
/// 作る前に統合ツリーを作り直す（基準のブランチが進んでいれば反映し、衝突する Change に印を付ける）。
pub fn build_bundle(board: &Board, b: &Bundle) -> Result<String, BundleError> {
    let repo = Repo {
        root: PathBuf::from(&b.repo),
    };
    let base = bundle_base(board, b).map_err(BundleError::other)?;
    if base != "HEAD" && !branch_exists(&repo, &base) {
        return Err(BundleError::other(format!(
            "{}。PR 用ブランチを作れません",
            missing_base_text(&base, &b.repo)
        )));
    }
    rebuild_repo(board, &repo.root).map_err(BundleError::other)?;
    let chosen = bundle_changes(board, b).map_err(BundleError::other)?;
    let chosen_items = items(&chosen.iter().collect::<Vec<_>>());
    if let Some(rc) = repo
        .replay_conflict(&base, &chosen_items)
        .map_err(|e| BundleError::other(e.to_string()))?
    {
        return Err(conflict_failure(
            &base,
            &chosen,
            &rc,
            "PR 用ブランチを作れません",
        ));
    }
    let branch = format!(
        "ccc/{}/pr-{}",
        board
            .board_id()
            .map_err(|e| BundleError::other(e.to_string()))?,
        b.id
    );
    repo.build_bundle_branch(&base, &branch, &chosen_items)
        .map_err(|e| BundleError::other(e.to_string()))?;
    for c in chosen {
        board
            .set_change_state(c.id, ChangeState::Bundled, c.conflict.as_deref())
            .map_err(|e| BundleError::other(e.to_string()))?;
    }
    Ok(branch)
}

/// Bundle の Change を、worktree の分岐元のブランチ（基準のブランチ）へ直接マージする。
/// マージしたら、ブランチ名と説明を返す。Change は取り込み済みにし、統合ツリーを作り直す。
/// - マージの前に統合ツリーを作り直す（基準のブランチが進んでいれば反映する）
/// - 衝突したときは何も変えずに理由（`BundleFailure::Conflict`）を返す。統合ツリーを作り直したので、
///   基準のブランチと衝突する Change には衝突の印が付いており、change_resolve で解消できる
/// - ブランチを開いている作業ディレクトリに未コミットの変更があるときは、何も変えずに理由（`BundleFailure::Dirty`）を返す
pub fn merge_bundle(board: &Board, b: &Bundle) -> Result<(String, String), BundleError> {
    let repo = Repo {
        root: PathBuf::from(&b.repo),
    };
    let base = bundle_base(board, b).map_err(BundleError::other)?;
    if base == "HEAD" {
        return Err(BundleError::other(
            "基準のブランチが分からない（ブランチを開いていない状態で始めた）ため、マージできません",
        ));
    }
    if !branch_exists(&repo, &base) {
        return Err(BundleError::other(format!(
            "{}。マージできません（何も変えていません）",
            missing_base_text(&base, &b.repo)
        )));
    }
    rebuild_repo(board, &repo.root).map_err(BundleError::other)?;
    let chosen = bundle_changes(board, b).map_err(BundleError::other)?;
    let ids = chosen
        .iter()
        .map(|c| format!("#{}", c.id))
        .collect::<Vec<_>>()
        .join(", ");
    let msg = format!("ccc2: Bundle #{} {}\n\nChange {ids}\n", b.id, b.title);
    let text = match repo
        .merge_into_branch(&base, &items(&chosen.iter().collect::<Vec<_>>()), &msg)
        .map_err(|e| BundleError::other(e.to_string()))?
    {
        ccc2_stack::MergeOutcome::Merged(rev) => {
            format!("{base} にマージしました（{}）", &rev[..rev.len().min(8)])
        }
        ccc2_stack::MergeOutcome::AlreadyMerged => {
            format!("中身はすでに {base} に入っていました（何も変えていません）")
        }
        ccc2_stack::MergeOutcome::Conflict(rc) => {
            return Err(conflict_failure(
                &base,
                &chosen,
                &rc,
                "マージを中止しました",
            ));
        }
        ccc2_stack::MergeOutcome::Dirty(dir, files) => {
            return Err(BundleError {
                kind: BundleFailure::Dirty,
                text: format!(
                    "{base} を開いている {} に未コミットの変更があるため、マージを中止しました（衝突ではありません。何も変えていません）。未コミットのファイル: {}。変更をコミットするか片付けてから、同じ Bundle のまま再挑戦してください（画面の「再挑戦」か bundle_retry）",
                    dir.display(),
                    shorten_list(&files, 10)
                ),
            });
        }
    };
    for c in &chosen {
        board
            .set_change_state(c.id, ChangeState::Merged, None)
            .map_err(|e| BundleError::other(e.to_string()))?;
        board
            .add_message(
                &ccc_msg(
                    c.epic_id,
                    MessageKind::System,
                    format!(
                        "Change #{}「{}」は Bundle #{} で {base} にマージされました",
                        c.id, c.title, b.id
                    ),
                )
                .reference(format!("change:{}", c.id)),
            )
            .map_err(|e| BundleError::other(e.to_string()))?;
    }
    rebuild_repo(board, &repo.root).map_err(BundleError::other)?;
    Ok((base, text))
}

/// 長い一覧を、先頭の `n` 件と残りの件数にまとめる。
fn shorten_list(v: &[String], n: usize) -> String {
    if v.len() <= n {
        v.join(", ")
    } else {
        format!("{} ほか {} 件", v[..n].join(", "), v.len() - n)
    }
}

/// 取り込み済みになった Change を外す。外したものの説明を返す。
pub fn refresh_merged(board: &Board) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let all = board.list_changes().map_err(|e| e.to_string())?;
    let mut touched: Vec<String> = Vec::new();
    for c in all.iter().filter(|c| c.state.is_open()) {
        let repo = Repo {
            root: PathBuf::from(&c.repo),
        };
        if !repo.root.is_dir() {
            continue;
        }
        let base = change_base(board, c);
        if base != "HEAD" && !branch_exists(&repo, &base) {
            continue; // 基準のブランチが無い（rebuild_repo が知らせる）
        }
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
                .add_message(
                    &ccc_msg(c.epic_id, MessageKind::System, text.clone())
                        .reference(format!("change:{}", c.id)),
                )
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

/// PR 用ブランチを作った（ブランチ作成済みの）Bundle のうち、ブランチがあとから基準のブランチに入ったもの
/// （PR のマージ・手でのマージ・rebase・squash など、ccc2 の外で入ったもの）をマージ済みにする。
/// 入ったブランチはローカルのものだけ消す（リモートのブランチや PR には触らない）。
/// マージ済みにしたら Main session に知らせる（Board のやり取りに残し、notify を付ける）。
/// マージ済みにした Bundle の番号と知らせた文、確かめられなかった Bundle の理由を返す
/// （1 つ確かめられなくても、ほかの Bundle は確かめる）。
///
/// - 入ったかどうかは `Repo::branch_merged_into` で確かめる（祖先・同じ内容のコミット・squash）
/// - まだ入っていない Bundle と、ローカルのブランチが見つからない Bundle は何も変えない
/// - ブランチを worktree で開いているときは消さず、そのことを文に書く
pub fn refresh_merged_bundles(board: &Board) -> Result<MergedBundles, String> {
    let mut out = MergedBundles::default();
    let mut bundles = board.list_bundles().map_err(|e| e.to_string())?;
    bundles.sort_by_key(|b| b.id); // 古い順に知らせる
    for b in bundles
        .iter()
        .filter(|b| b.state == BundleState::Created && b.mode == BundleMode::Pr)
    {
        let Some(branch) = b.branch.as_deref() else {
            continue;
        };
        let repo = Repo {
            root: PathBuf::from(&b.repo),
        };
        if !repo.root.is_dir() || repo.try_rev(&format!("refs/heads/{branch}")).is_none() {
            continue;
        }
        let Ok(base) = bundle_base(board, b) else {
            continue;
        };
        if base == "HEAD" || base == branch || !branch_exists(&repo, &base) {
            continue;
        }
        let how = match repo.branch_merged_into(&base, branch) {
            Ok(Some(how)) => how,
            Ok(None) => continue,
            Err(e) => {
                out.errors.push(format!(
                    "Bundle #{} の PR 用ブランチを確かめられません: {e}",
                    b.id
                ));
                continue;
            }
        };
        let removed = match repo.delete_branch(branch) {
            Ok(()) => "用が済んだローカルの PR 用ブランチは消しました".to_string(),
            Err(e) => format!("ローカルの PR 用ブランチは消していません（{e}）"),
        };
        let text = format!(
            "Bundle #{}「{}」の PR 用ブランチ {branch} は {base} に入っていたので（{}）、マージ済みにしました。{removed}。リモートのブランチと PR には触れていません（リポジトリ {}）。",
            b.id,
            b.title,
            how.label(),
            b.repo
        );
        board
            .set_bundle_state(b.id, BundleState::Merged, None, Some(&text))
            .map_err(|e| e.to_string())?;
        board
            .add_message(
                &ccc_msg(None, MessageKind::Report, text.clone())
                    .reference(format!("bundle:{}", b.id))
                    .notify(true),
            )
            .map_err(|e| e.to_string())?;
        out.merged.push((b.id, text));
    }
    Ok(out)
}

/// `refresh_merged_bundles` の結果。
#[derive(Debug, Default)]
pub struct MergedBundles {
    /// マージ済みにした Bundle の番号と、Main session に知らせた文
    pub merged: Vec<(i64, String)>,
    /// 確かめられなかった Bundle の理由（ログに出す）
    pub errors: Vec<String>,
}

/// 画面に出すための、リポジトリごとのまとめ。
pub struct RepoStack {
    pub repo: String,
    /// まだ片付いていない Change の基準のブランチ（無ければ、すべての Change のもの）
    pub bases: Vec<String>,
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

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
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
        rebuild_for_epic(board, &t).unwrap();
        t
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

        let b = board
            .propose_bundle(&NewBundle {
                repo: changes[0].repo.clone(),
                title: "PR".into(),
                note: String::new(),
                change_ids: vec![changes[0].id],
                mode: BundleMode::Pr,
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
        git(&repo, &["merge", "-q", "--ff-only", &branch]);
        let msgs = refresh_merged(&board).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(board.list_changes().unwrap()[0].state, ChangeState::Merged);
    }

    /// PR 用ブランチが ccc2 の外で基準のブランチに入った Bundle は、マージ済みになり、ローカルの PR 用ブランチが
    /// 消え、Main session に知らせが届く（そのまま・rebase・squash）。まだ入っていない Bundle は何も変わらない
    #[test]
    fn pr_bundles_merged_outside_become_merged() {
        let (_t, repo, board, paths) = setup();
        let mut bundles = vec![];
        for (i, file) in ["f1.txt", "f2.txt", "f3.txt", "f4.txt"].iter().enumerate() {
            let new = NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new(format!("e{i}"), "g")
            };
            run_epic(&board, &paths, new, None, |wd| {
                std::fs::write(wd.join(file), "1\n").unwrap();
                git(wd, &["add", "-A"]);
                git(wd, &["commit", "-q", "-m", "one"]);
                std::fs::write(wd.join(file), "1\n2\n").unwrap();
            });
            let c = board.list_changes().unwrap().last().unwrap().clone();
            let b = board
                .propose_bundle(&NewBundle {
                    repo: c.repo.clone(),
                    title: format!("PR {i}"),
                    note: String::new(),
                    change_ids: vec![c.id],
                    mode: BundleMode::Pr,
                    auto: false,
                    created_by: "main".into(),
                })
                .unwrap();
            let branch = build_bundle(&board, &b).unwrap();
            board
                .set_bundle_state(b.id, BundleState::Created, Some(&branch), None)
                .unwrap();
            bundles.push((b.id, branch));
        }
        let has = |b: &str| {
            Repo { root: repo.clone() }
                .try_rev(&format!("refs/heads/{b}"))
                .is_some()
        };
        let state = |id: i64| board.get_bundle(id).unwrap().state;
        // まだどれも入っていない: 何も変わらない
        let r = refresh_merged_bundles(&board).unwrap();
        assert!(r.merged.is_empty() && r.errors.is_empty(), "{r:?}");
        assert!(
            bundles
                .iter()
                .all(|(id, b)| state(*id) == BundleState::Created && has(b))
        );

        // 1: そのままマージ、2: rebase（コミットを積み直す）、3: squash。4 は入れない
        git(&repo, &["merge", "-q", "--no-edit", &bundles[0].1]);
        git(&repo, &["cherry-pick", &format!("main..{}", bundles[1].1)]);
        git(&repo, &["merge", "-q", "--squash", &bundles[2].1]);
        git(&repo, &["commit", "-q", "-m", "squashed"]);
        let r = refresh_merged_bundles(&board).unwrap();
        assert!(r.errors.is_empty(), "{r:?}");
        let ids: Vec<i64> = r.merged.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [bundles[0].0, bundles[1].0, bundles[2].0]);
        for (id, branch) in &bundles[..3] {
            assert_eq!(state(*id), BundleState::Merged);
            assert!(!has(branch), "{branch} が残っている");
            // Main session への知らせ
            let msgs = board
                .messages_for_reference(&format!("bundle:{id}"))
                .unwrap();
            let m = msgs
                .iter()
                .find(|m| m.body.contains("マージ済みにしました"))
                .unwrap();
            assert_eq!(m.notify_main, 1);
            assert!(
                m.body
                    .contains("リモートのブランチと PR には触れていません"),
                "{}",
                m.body
            );
        }
        let text = |i: usize| &r.merged[i].1;
        assert!(text(0).contains("そのまま"), "{}", text(0));
        assert!(text(1).contains("rebase"), "{}", text(1));
        assert!(text(2).contains("squash"), "{}", text(2));
        assert!(text(0).contains("ローカルの PR 用ブランチは消しました"));
        // 4 は入っていないので、状態もブランチもそのまま
        assert_eq!(state(bundles[3].0), BundleState::Created);
        assert!(has(&bundles[3].1));
        // 2 度目は何もしない
        assert!(refresh_merged_bundles(&board).unwrap().merged.is_empty());
    }

    /// 入った PR 用ブランチを worktree で開いているときは、マージ済みにするがブランチは消さない
    #[test]
    fn merged_pr_branch_open_in_a_worktree_is_kept() {
        let (t, repo, board, paths) = setup();
        let new = NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new("e", "g")
        };
        run_epic(&board, &paths, new, None, |wd| {
            std::fs::write(wd.join("a.txt"), "1\n2\n").unwrap()
        });
        let c = board.list_changes().unwrap()[0].clone();
        let b = board
            .propose_bundle(&NewBundle {
                repo: c.repo.clone(),
                title: "PR".into(),
                note: String::new(),
                change_ids: vec![c.id],
                mode: BundleMode::Pr,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap();
        let branch = build_bundle(&board, &b).unwrap();
        board
            .set_bundle_state(b.id, BundleState::Created, Some(&branch), None)
            .unwrap();
        git(&repo, &["merge", "-q", "--ff-only", &branch]);
        let wt = canonical(t.path()).join("open-pr");
        git(
            &repo,
            &["worktree", "add", "-q", &wt.display().to_string(), &branch],
        );
        let r = refresh_merged_bundles(&board).unwrap();
        assert_eq!(r.merged.len(), 1);
        assert!(
            r.merged[0].1.contains("消していません"),
            "{}",
            r.merged[0].1
        );
        assert_eq!(board.get_bundle(b.id).unwrap().state, BundleState::Merged);
        assert!(
            Repo { root: repo }
                .try_rev(&format!("refs/heads/{branch}"))
                .is_some()
        );
    }

    /// mode=merge の Bundle: 分岐元のブランチ（main）へ直接マージし、Change は取り込み済みになる。
    /// 衝突するときは何も変えず、理由を返す
    #[test]
    fn bundle_merges_into_the_base_branch() {
        let (_t, repo, board, paths) = setup();
        let mk = |title: &str, file: &'static str, body: &'static str| {
            let new = NewEpic {
                cwd: repo.display().to_string(),
                ..NewEpic::new(title, "g")
            };
            run_epic(&board, &paths, new, None, move |wd| {
                std::fs::write(wd.join(file), body).unwrap()
            });
            board.list_changes().unwrap().last().unwrap().clone()
        };
        let a = mk("a", "a.txt", "1\n2\n");
        let propose = |ids: Vec<i64>| {
            board
                .propose_bundle(&NewBundle {
                    repo: a.repo.clone(),
                    title: "取り込み".into(),
                    note: String::new(),
                    change_ids: ids,
                    mode: BundleMode::Merge,
                    auto: false,
                    created_by: "main".into(),
                })
                .unwrap()
        };
        let before = git(&repo, &["rev-parse", "main"]);
        let (branch, text) = merge_bundle(&board, &propose(vec![a.id])).unwrap();
        assert_eq!(branch, "main");
        assert!(text.contains("main にマージしました"), "{text}");
        assert_ne!(git(&repo, &["rev-parse", "main"]), before);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "1\n2\n"
        );
        assert_eq!(board.get_change(a.id).unwrap().state, ChangeState::Merged);
        assert!(
            refresh_merged(&board).unwrap().is_empty(),
            "二重に知らせない"
        );

        // main 側で同じ所を変えてから、衝突する Change をマージしようとする
        let b = mk("b", "sub/x.txt", "b\n");
        std::fs::write(repo.join("sub/x.txt"), "main\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "main side"]);
        let head = git(&repo, &["rev-parse", "main"]);
        let e = merge_bundle(&board, &propose(vec![b.id])).unwrap_err();
        assert_eq!(e.kind, BundleFailure::Conflict);
        assert!(
            e.text.contains("衝突") && e.text.contains("change_resolve"),
            "{}",
            e.text
        );
        assert!(board.get_change(b.id).unwrap().conflict.is_some());
        assert_eq!(git(&repo, &["rev-parse", "main"]), head);
        assert_eq!(board.get_change(b.id).unwrap().state, ChangeState::Stacked);
    }

    /// 開き直した Epic の成果: 前の Change が積み上げ中なら同じ Change を伸ばし、
    /// PR になっていれば新しい Change として、その先の分だけを積む。積んだ Change は成果物に残る。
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

        // 積み上げ中のまま開き直す → 同じ Change が伸びる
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

        // PR になった後に開き直す → 新しい Change は前の Change の先から
        board
            .set_change_state(changes[0].id, ChangeState::Bundled, None)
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

    #[test]
    fn conflict_is_resolved_into_the_same_change() {
        let (_t, repo, board, paths) = setup();
        let mk = |title: &str, base: Option<String>| NewEpic {
            cwd: repo.display().to_string(),
            base,
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("一", None), None, |wd| {
            std::fs::write(wd.join("a.txt"), "one\n").unwrap()
        });
        run_epic(&board, &paths, mk("二", None), None, |wd| {
            std::fs::write(wd.join("a.txt"), "two\n").unwrap()
        });
        let second = board.list_changes().unwrap()[1].clone();
        assert!(
            second.conflict.is_some(),
            "a.txt の同じ行を変えたので衝突する"
        );

        // 解消の Epic: 統合ツリーの上で Change を合わせる途中の worktree ができる
        let t = board
            .create_epic(&mk("解消", Some(format!("resolve:{}", second.id))))
            .unwrap();
        let notes = assign_worktree(&board, &paths, &t, None).unwrap();
        assert!(notes.iter().any(|n| n.contains("a.txt")), "{notes:?}");
        let t = board.get_epic(t.id).unwrap();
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
        assert!(msg.contains("更新しました"), "{msg}");
        rebuild_for_epic(&board, &t).unwrap();

        // Change は増えず、元の Change が新しいブランチで衝突なしになる
        let changes = board.list_changes().unwrap();
        assert_eq!(changes.len(), 2);
        let updated = changes.iter().find(|c| c.id == second.id).unwrap();
        assert!(updated.conflict.is_none(), "{:?}", updated.conflict);
        assert_eq!(updated.branch, t.branch.unwrap());
        assert_eq!(
            updated.epic_id, second.epic_id,
            "元の Epic の Change のまま"
        );
    }

    /// 手動の Epic: 人間が画面で作った白紙の Epic を、Epic Agent が人間と決めた内容で埋め、
    /// 完了の報告 → Main session が閉じる → 変更スタックに積まれる、まで普通の Epic と同じ流れに乗る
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

    /// 先の Change を取り下げると、統合ツリーから外れ、それと衝突していた後ろの Change が統合ツリーに入る
    #[test]
    fn dropping_a_change_clears_the_conflict_behind_it() {
        let (_t, repo, board, paths) = setup();
        let mk = |title: &str| NewEpic {
            cwd: repo.display().to_string(),
            ..NewEpic::new(title, "g")
        };
        run_epic(&board, &paths, mk("古い"), None, |wd| {
            std::fs::write(wd.join("a.txt"), "old\n").unwrap()
        });
        run_epic(&board, &paths, mk("新しい"), None, |wd| {
            std::fs::write(wd.join("a.txt"), "new\n").unwrap()
        });
        let changes = board.list_changes().unwrap();
        let (old, new) = (changes[0].clone(), changes[1].clone());
        assert!(
            new.conflict.is_some(),
            "古い Change と同じ行を変えたので衝突する"
        );
        let show = |r: &str| git(&repo, &["show", &format!("{r}:a.txt")]);
        assert_eq!(show(&integration_ref(&board, "main")), "old\n");

        board
            .drop_change(old.id, "新しい Change に含まれる", "main")
            .unwrap();
        assert_eq!(
            rebuild_requested(&board).unwrap(),
            vec![repo.display().to_string()]
        );

        let new = board.get_change(new.id).unwrap();
        assert!(new.conflict.is_none(), "{:?}", new.conflict);
        assert_eq!(new.state, ChangeState::Stacked);
        assert_eq!(
            show(&integration_ref(&board, "main")),
            "new\n",
            "取り下げた Change は統合ツリーに入らない"
        );
        // 取り下げた Change のブランチは残る
        git(&repo, &["rev-parse", "--verify", &old.branch]);
        // 衝突が解けたことが後ろの Change の Epic に記録され、Main session に知らせる
        let m = board
            .messages_for_epic(new.epic_id.unwrap())
            .unwrap()
            .pop()
            .unwrap();
        assert!(m.body.contains("衝突が解け"), "{}", m.body);
        assert_ne!(m.notify_main, 0);
        // 頼みは一度だけ
        assert!(rebuild_requested(&board).unwrap().is_empty());
    }

    /// 統合ツリーを作った後に基準のブランチが進み、マージが衝突する。
    /// その Change は衝突として扱われ、change_resolve（Main session の道具）で解消の Epic を作れる。
    /// 解消したら、失敗した同じ Bundle のまま再挑戦してマージできる（新しい Bundle は作らない）
    #[test]
    fn merge_conflict_after_base_moved_is_resolvable_and_retried() {
        let t = tempfile::tempdir().unwrap();
        let tmp = canonical(t.path());
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        let paths = Paths {
            dir: tmp.join("acct"),
        };
        // MCP の道具と同じ Task Board を使うため、ファイルの DB にする
        let db = tmp.join("board.db");
        let board = Board::open(&db).unwrap();
        let project = board
            .create_project(&NewProject {
                name: "p".into(),
                host: None,
                dir: repo.display().to_string(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
                instructions: String::new(),
            })
            .unwrap();
        let new = NewEpic {
            cwd: repo.display().to_string(),
            project_id: Some(project.id),
            ..NewEpic::new("追記", "g")
        };
        run_epic(&board, &paths, new, Some(&project), |wd| {
            std::fs::write(wd.join("a.txt"), "1\nfrom-change\n").unwrap()
        });
        let c = board.list_changes().unwrap()[0].clone();
        assert!(c.conflict.is_none());

        // 基準のブランチが進む（統合ツリーはまだ古い）
        std::fs::write(repo.join("a.txt"), "1\nfrom-main\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "main side"]);
        let head = git(&repo, &["rev-parse", "main"]);
        assert!(
            board.get_change(c.id).unwrap().conflict.is_none(),
            "古いままでは衝突が分からない"
        );
        assert_eq!(
            rebuild_if_base_moved(&board).unwrap(),
            vec![repo.display().to_string()],
            "基準のブランチが進んだので作り直す"
        );
        assert!(
            rebuild_if_base_moved(&board).unwrap().is_empty(),
            "進んでいなければ作り直さない"
        );
        // 作り直しの前の状態に戻して、マージの前に作り直すことを確かめる
        board.set_change_conflict(c.id, None).unwrap();

        let bundle = board
            .propose_bundle(&NewBundle {
                repo: c.repo.clone(),
                title: "取り込み".into(),
                note: String::new(),
                change_ids: vec![c.id],
                mode: BundleMode::Merge,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap();
        let e = merge_bundle(&board, &bundle).unwrap_err();
        assert_eq!(e.kind, BundleFailure::Conflict, "{}", e.text);
        assert_eq!(git(&repo, &["rev-parse", "main"]), head, "何も変えない");
        board.fail_bundle(bundle.id, e.kind, &e.text).unwrap();
        assert_eq!(
            board.get_change(c.id).unwrap().conflict.as_deref(),
            Some("a.txt"),
            "マージで衝突した Change は衝突として扱う"
        );
        // 衝突したままでは再挑戦できない
        assert!(board.retry_bundle(bundle.id, "main").is_err());

        // Main session の change_resolve で解消の Epic を作れる
        let main = ccc2_mcp::Server {
            board: Board::open(&db).unwrap(),
            role: ccc2_mcp::Role::Main,
            peers: None,
            root: None,
            seen: Default::default(),
        };
        let resp = main
            .handle(&serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "change_resolve", "arguments": {"change_id": c.id}}
            }))
            .unwrap();
        assert!(resp["result"]["isError"].is_null(), "{resp}");
        let resolver = board
            .list_epics()
            .unwrap()
            .into_iter()
            .find(|e| e.base.as_deref() == Some(format!("resolve:{}", c.id).as_str()))
            .expect("解消の Epic ができる");
        let notes = assign_worktree(&board, &paths, &resolver, Some(&project)).unwrap();
        assert!(notes.iter().any(|n| n.contains("a.txt")), "{notes:?}");
        let resolver = board.get_epic(resolver.id).unwrap();
        let wd = PathBuf::from(resolver.workdir.as_deref().unwrap());
        assert!(
            std::fs::read_to_string(wd.join("a.txt"))
                .unwrap()
                .contains("<<<<<<<")
        );
        std::fs::write(wd.join("a.txt"), "1\nfrom-main\nfrom-change\n").unwrap();
        board.set_epic_state(resolver.id, EpicState::Done).unwrap();
        let resolver = board.get_epic(resolver.id).unwrap();
        register_change(&board, &resolver).unwrap().unwrap();
        rebuild_for_epic(&board, &resolver).unwrap();
        assert!(board.get_change(c.id).unwrap().conflict.is_none());

        // 同じ Bundle のまま再挑戦する（人間のボタン＝承認済みにしてすぐ作り直す）
        let again = board.retry_bundle(bundle.id, "human").unwrap();
        assert_eq!(again.id, bundle.id);
        assert_eq!(again.state, BundleState::Approved);
        let (branch, text) = merge_bundle(&board, &again).unwrap();
        assert_eq!(branch, "main");
        assert!(text.contains("マージしました"), "{text}");
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "1\nfrom-main\nfrom-change\n"
        );
        assert_eq!(
            board.list_bundles().unwrap().len(),
            1,
            "新しい Bundle は作らない"
        );
    }

    /// 分岐元のブランチを開いている作業ディレクトリに未コミットの変更があるときは、衝突とは区別して知らせる
    /// （Change に衝突の印は付けない）。片付ければ同じ Bundle のまま再挑戦できる
    #[test]
    fn dirty_worktree_is_reported_apart_from_conflicts() {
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
        let bundle = board
            .propose_bundle(&NewBundle {
                repo: c.repo.clone(),
                title: "取り込み".into(),
                note: String::new(),
                change_ids: vec![c.id],
                mode: BundleMode::Merge,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap();
        let e = merge_bundle(&board, &bundle).unwrap_err();
        assert_eq!(e.kind, BundleFailure::Dirty);
        assert!(
            e.text.contains("未コミットの変更")
                && e.text.contains("衝突ではありません")
                && e.text.contains("sub/x.txt"),
            "{}",
            e.text
        );
        assert!(board.get_change(c.id).unwrap().conflict.is_none());
        board.fail_bundle(bundle.id, e.kind, &e.text).unwrap();
        // 片付けて再挑戦（Main session は承認待ちに戻す）
        git(&repo, &["checkout", "--", "sub/x.txt"]);
        let again = board.retry_bundle(bundle.id, "main").unwrap();
        assert_eq!(again.state, BundleState::Proposed);
        assert_eq!(again.failure, Some(BundleFailure::Dirty));
        board
            .set_bundle_state(bundle.id, BundleState::Approved, None, None)
            .unwrap();
        let again = board.get_bundle(bundle.id).unwrap();
        merge_bundle(&board, &again).unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "1\n2\n"
        );
    }

    fn merge_bundle_of(board: &Board, c: &Change) -> Result<(String, String), BundleError> {
        let b = board
            .propose_bundle(&NewBundle {
                repo: c.repo.clone(),
                title: "取り込み".into(),
                note: String::new(),
                change_ids: vec![c.id],
                mode: BundleMode::Merge,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap();
        merge_bundle(board, &b)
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
        let (branch, _) = merge_bundle_of(&board, &c).unwrap();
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
        let (branch, _) = merge_bundle_of(&board, &c).unwrap();
        assert_eq!(branch, "feat/x");
        assert_eq!(git(&repo, &["show", "feat/x:a.txt"]), "1\nx\n");
        assert_eq!(
            git(&repo, &["rev-parse", "main"]),
            main_before,
            "main は変えない"
        );
        // 統合ツリーも基準のブランチごと
        assert!(
            Repo { root: repo.clone() }
                .try_rev(&integration_ref(&board, "feat/x"))
                .is_some()
        );
        // 使えないブランチの名前は断る
        let bad = board.create_epic(&NewEpic {
            cwd: repo.display().to_string(),
            base_branch: Some("feat x".into()),
            ..NewEpic::new("x", "g")
        });
        assert!(bad.is_err());
    }

    /// 基準のブランチが違う Change は、同じ Bundle に入れられない。
    #[test]
    fn changes_on_different_base_branches_cannot_share_a_bundle() {
        let (_t, repo, board, paths) = setup();
        git(&repo, &["branch", "feat/y"]);
        let on = |branch: &str, file: &'static str| {
            let new = NewEpic {
                cwd: repo.display().to_string(),
                base_branch: Some(branch.into()),
                ..NewEpic::new(branch, "g")
            };
            run_epic(&board, &paths, new, None, move |wd| {
                std::fs::write(wd.join(file), "z\n").unwrap()
            });
            board.list_changes().unwrap().last().unwrap().clone()
        };
        let a = on("main", "m.txt");
        let b = on("feat/y", "y.txt");
        let err = board
            .propose_bundle(&NewBundle {
                repo: a.repo.clone(),
                title: "まとめ".into(),
                note: String::new(),
                change_ids: vec![a.id, b.id],
                mode: BundleMode::Merge,
                auto: false,
                created_by: "main".into(),
            })
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("基準のブランチ") && err.contains("feat/y"),
            "{err}"
        );
        assert!(board.list_bundles().unwrap().is_empty());
        // 基準のブランチごとの統合ツリーで、どちらも衝突しない
        assert!(
            board
                .list_changes()
                .unwrap()
                .iter()
                .all(|c| c.conflict.is_none())
        );
    }

    /// 基準のブランチが消されていたら、黙って壊れずに理由を付けて知らせる（統合ツリー・マージ・worktree）。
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
        assert_eq!(rebuild_if_base_moved(&board).unwrap().len(), 1);
        assert_eq!(notices(&board), 1);
        // 何度見ても知らせは 1 度だけ
        rebuild_if_base_moved(&board).unwrap();
        rebuild_repo(&board, &repo).unwrap();
        assert_eq!(notices(&board), 1);
        let m = board
            .recent_messages(500)
            .unwrap()
            .into_iter()
            .find(|m| m.body.contains("feat/gone"))
            .unwrap();
        assert!(m.notify_main != 0, "Main session に知らせる");
        assert!(m.body.contains(&format!("#{}", c.id)), "{}", m.body);
        // マージは理由を付けて断る（何も変えない）
        let e = merge_bundle_of(&board, &c).unwrap_err();
        assert!(
            e.text.contains("feat/gone") && e.text.contains("ありません"),
            "{}",
            e.text
        );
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
        // ブランチが戻れば、また統合ツリーに入る
        git(&repo, &["branch", "feat/gone", "main"]);
        assert_eq!(rebuild_if_base_moved(&board).unwrap().len(), 1);
        assert!(
            Repo { root: repo }
                .try_rev(&integration_ref(&board, "feat/gone"))
                .is_some()
        );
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
            })
            .unwrap();
        assert_eq!(change_base(&board, &c), "release");
    }
}
