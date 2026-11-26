//! 幹とフィーチャーブランチの操作（specs/ccc2/feature-branches.md）。
//!
//! git と Task Board の両方を触る操作をここにまとめ、Main session の道具（MCP）・画面・ccc2 本体の
//! オーケストレーターから同じものを使う。git は手元のリポジトリだけを触る（fetch・push はしない）。
//!
//! - 作る・状態を変える・マージされたと確定する: 道具・画面からすぐに行う
//! - 載せ替え（`restack`）: 頼み（meta の `features.restack:<id>`）を置き、オーケストレーターが行う

use ccc2_board::{
    Board, Change, Epic, Feature, FeatureKind, FeatureState, MessageKind, NewEpic, NewFeature,
    NewMessage, Project,
};
use ccc2_stack::{Repo, Restack};
use std::path::Path;

/// 載せ替えの頼みの meta のキーの頭（後ろにフィーチャーブランチの番号）。
pub const RESTACK_REQUEST: &str = "features.restack:";
/// 載せ替えの衝突を直す Epic を起こしたときの、元の先頭（後ろにフィーチャーブランチの番号）。
const RESTACK_FROM: &str = "features.restack_from:";
/// 同じ Change・ブランチの直しを、自動で起こすのをやめる失敗の回数。
pub const FIX_LIMIT: i64 = 2;

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn msg(
    epic_id: Option<i64>,
    kind: MessageKind,
    body: String,
    reference: String,
    notify: bool,
) -> NewMessage {
    NewMessage {
        epic_id,
        kind,
        author: "ccc".into(),
        body,
        reference: Some(reference),
        notify_main: notify,
    }
}

/// Project のリポジトリ（本体の根）。git で管理していない・リモートの Project は Err。
pub fn project_repo(p: &Project) -> Result<Repo, String> {
    if p.is_remote() {
        return Err(format!(
            "Project {} はリモートなので、ブランチを扱えません",
            p.name
        ));
    }
    let dir = Path::new(&p.dir);
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let r = Repo::discover(&dir)
        .map_err(|_| format!("Project {} は git で管理していません", p.name))?;
    Ok(Repo {
        root: r.main_root().map_err(e)?,
    })
}

fn branch_exists(repo: &Repo, b: &str) -> bool {
    repo.try_rev(&format!("refs/heads/{b}")).is_some()
}

/// 幹の名前を決める（Project に決めてあればそれ。無ければ `main`・`master`・本体の今のブランチの順）。
pub fn trunk_name(p: &Project, repo: &Repo) -> String {
    if let Some(t) = &p.trunk {
        return t.clone();
    }
    ["main", "master"]
        .into_iter()
        .find(|b| branch_exists(repo, b))
        .map(str::to_string)
        .or_else(|| repo.current_branch())
        .unwrap_or_else(|| "main".into())
}

/// Project の幹の記録（無ければ作り、Project に名前を覚える）。
pub fn ensure_trunk(board: &Board, p: &Project) -> Result<Feature, String> {
    let repo = project_repo(p)?;
    let name = trunk_name(p, &repo);
    if p.trunk.is_none() {
        board
            .set_project_branching(
                p.id,
                Some(&name),
                p.trunk_merge,
                p.pr_merge_method,
                &p.merge_test,
            )
            .map_err(e)?;
    }
    let root = repo.root.display().to_string();
    let f = board
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: root,
            name,
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .map_err(e)?;
    Ok(f)
}

/// 名前（幹の名前も可）から Project のブランチの記録を探す。
pub fn find(board: &Board, p: &Project, name: &str) -> Result<Feature, String> {
    board
        .project_feature(p.id, name.trim())
        .map_err(e)?
        .ok_or_else(|| {
            format!(
                "Project {} にフィーチャーブランチ {} はありません（feature_list で一覧を見られます）",
                p.name,
                name.trim()
            )
        })
}

/// フィーチャーブランチを作る（手元のブランチを分岐元の今の先頭から作る）。
/// 同じ名前のブランチがすでにあれば、それを管理に入れる（分岐の時点は分岐元との merge-base）。
/// `parent` の既定は default ブランチ（幹）。
pub fn create_feature(
    board: &Board,
    p: &Project,
    name: &str,
    parent: Option<&str>,
) -> Result<(Feature, String), String> {
    let name = name.trim();
    if let Some(why) = ccc2_board::bad_branch_name(name) {
        return Err(format!("ブランチの名前「{name}」は使えません（{why}）"));
    }
    let repo = project_repo(p)?;
    let trunk = ensure_trunk(board, p)?;
    if board.project_feature(p.id, name).map_err(e)?.is_some() {
        return Err(format!("{name} はもう管理しています"));
    }
    let parent = match parent.map(str::trim).filter(|s| !s.is_empty()) {
        None => trunk,
        Some(n) => find(board, p, n)?,
    };
    if parent.state.is_finished() {
        return Err(format!(
            "分岐元の {} は{}です",
            parent.name,
            parent.state.label()
        ));
    }
    if !branch_exists(&repo, &parent.name) {
        return Err(format!(
            "分岐元のブランチ {} がリポジトリ {} にありません",
            parent.name,
            repo.root.display()
        ));
    }
    let (fork, what) = if branch_exists(&repo, name) {
        let mb = repo.merge_base(&parent.name, name).map_err(e)?;
        (mb, "すでにあるブランチを管理に入れました")
    } else {
        let head = repo
            .rev(&format!("refs/heads/{}", parent.name))
            .map_err(e)?;
        repo.update_ref(&format!("refs/heads/{name}"), &head)
            .map_err(e)?;
        (head, "手元にブランチを作りました（push はしていません）")
    };
    let f = board
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: repo.root.display().to_string(),
            name: name.into(),
            kind: Some(FeatureKind::Feature),
            parent_id: Some(parent.id),
            fork_rev: Some(fork.clone()),
            state: None,
        })
        .map_err(e)?;
    Ok((
        f,
        format!(
            "フィーチャーブランチ {name} を作りました（分岐元 {}・分岐の時点 {}）。{what}",
            parent.name,
            &fork[..fork.len().min(10)],
        ),
    ))
}

/// PR に出した（レビュー待ち・凍結）にする。今の先頭を PR の時点として覚える。
pub fn mark_in_review(board: &Board, p: &Project, f: &Feature) -> Result<String, String> {
    if f.is_trunk() {
        return Err(format!("{} は幹なので PR に出せません", f.name));
    }
    if f.state != FeatureState::Open {
        return Err(format!(
            "{} は{}です（PR に出せるのは作業中のブランチだけ）",
            f.name,
            f.state.label()
        ));
    }
    let repo = project_repo(p)?;
    let head = repo.rev(&format!("refs/heads/{}", f.name)).map_err(e)?;
    board
        .set_feature_state(f.id, FeatureState::InReview, Some(&head))
        .map_err(e)?;
    let text = format!(
        "{} をレビュー待ち（凍結）にしました（PR の時点 {}）。新しい作業は子のフィーチャーブランチを作って積みます。レビューの指摘の直しだけ review_fix=true で当てられます",
        f.name,
        &head[..head.len().min(10)]
    );
    Ok(text)
}

/// 作業中に戻す（PR を閉じた・大きな直しが要る）。
pub fn mark_open(board: &Board, f: &Feature) -> Result<String, String> {
    if f.state != FeatureState::InReview {
        return Err(format!(
            "{} は{}です（作業に戻せるのはレビュー待ちのブランチだけ）",
            f.name,
            f.state.label()
        ));
    }
    board
        .set_feature_state(f.id, FeatureState::Open, None)
        .map_err(e)?;
    Ok(format!("{} を作業中に戻しました", f.name))
}

/// 削除する（状態は abandoned）。手元のブランチは消さずに `canceled/<元の名前>` へ付け替える
/// （同じ名前があれば末尾に -2・-3… を付ける）。当たっている終わっていない Epic と、片付いていない Change があれば断る。
pub fn abandon(board: &Board, f: &Feature) -> Result<String, String> {
    if f.is_trunk() || f.state.is_finished() {
        return Err(format!(
            "{} は{}なので削除できません",
            f.name,
            f.state_label()
        ));
    }
    let (epics, changes) = targeting(board, &f.name)?;
    if !epics.is_empty() || !changes.is_empty() {
        return Err(format!(
            "{} には動いている Epic（{}）か片付いていない Change（{}）があります。先に付け替えるか、中止・取り下げしてください",
            f.name,
            ids(&epics.iter().map(|e| e.id).collect::<Vec<_>>()),
            ids(&changes.iter().map(|c| c.id).collect::<Vec<_>>())
        ));
    }
    let mut renamed = None;
    if let Some(p) = f.project_id.and_then(|id| board.get_project(id).ok())
        && let Ok(repo) = project_repo(&p)
        && branch_exists(&repo, &f.name)
    {
        let base = format!("canceled/{}", f.name);
        let mut to = base.clone();
        let mut n = 2;
        while branch_exists(&repo, &to) || board.find_feature(&f.repo, &to).map_err(e)?.is_some() {
            to = format!("{base}-{n}");
            n += 1;
        }
        repo.rename_branch(&f.name, &to).map_err(e)?;
        board.rename_feature(f.id, &to, Some(&f.name)).map_err(e)?;
        renamed = Some(to);
    }
    board
        .set_feature_state(f.id, FeatureState::Abandoned, None)
        .map_err(e)?;
    Ok(match renamed {
        Some(to) => format!(
            "{} を削除しました（手元のブランチは消さずに {to} に名前を変えました）",
            f.name
        ),
        None => format!(
            "{} を削除しました（手元にブランチはありませんでした）",
            f.name
        ),
    })
}

/// 削除したフィーチャーブランチを戻す（canceled/… を元の名前に付け直し、作業中にする）。
/// 元の名前のブランチが手元にある・管理している終わっていないブランチの名前と重なるときは理由を返す。
pub fn restore(board: &Board, f: &Feature) -> Result<String, String> {
    if f.state != FeatureState::Abandoned {
        return Err(format!(
            "{} は{}です（戻せるのは削除したブランチだけ）",
            f.name,
            f.state_label()
        ));
    }
    let orig = f
        .canceled_from
        .clone()
        .or_else(|| f.name.strip_prefix("canceled/").map(str::to_string))
        .unwrap_or_else(|| f.name.clone());
    if let Some(other) = board.find_feature(&f.repo, &orig).map_err(e)?
        && other.id != f.id
    {
        return Err(format!(
            "元の名前 {orig} は、ほかのフィーチャーブランチ（{}）が使っているので戻せません",
            other.state_label()
        ));
    }
    let p = f
        .project_id
        .and_then(|id| board.get_project(id).ok())
        .ok_or_else(|| format!("{} の Project が分かりません", f.name))?;
    let repo = project_repo(&p)?;
    if orig != f.name {
        if branch_exists(&repo, &orig) {
            return Err(format!(
                "元の名前のブランチ {orig} が手元にすでにあるので戻せません（feature_create で、そのブランチを管理に入れられます）"
            ));
        }
        if branch_exists(&repo, &f.name) {
            repo.rename_branch(&f.name, &orig).map_err(e)?;
        }
    }
    board.rename_feature(f.id, &orig, None).map_err(e)?;
    board
        .set_feature_state(f.id, FeatureState::Open, None)
        .map_err(e)?;
    Ok(format!("{} を {orig} に戻し、作業中にしました", f.name))
}

fn ids(v: &[i64]) -> String {
    if v.is_empty() {
        "-".into()
    } else {
        v.iter()
            .map(|i| format!("#{i}"))
            .collect::<Vec<_>>()
            .join("・")
    }
}

/// そのブランチに当たっている終わっていない Epic と、片付いていない Change。
fn targeting(board: &Board, name: &str) -> Result<(Vec<Epic>, Vec<Change>), String> {
    let epics = board
        .list_epics()
        .map_err(e)?
        .into_iter()
        .filter(|x| x.base_branch.as_deref() == Some(name) && !x.state.is_finished())
        .collect();
    let changes = board
        .list_changes()
        .map_err(e)?
        .into_iter()
        .filter(|c| c.base_branch == name && c.state.is_open())
        .collect();
    Ok((epics, changes))
}

/// 子のフィーチャーブランチ（終わっていないもの）。
pub fn children(board: &Board, f: &Feature) -> Result<Vec<Feature>, String> {
    Ok(board
        .list_features()
        .map_err(e)?
        .into_iter()
        .filter(|c| c.parent_id == Some(f.id) && !c.state.is_finished())
        .collect())
}

/// PR がマージされたと確定する（5.2）。
/// - 手元の分岐元にマージの内容が入っていなければ、`force` でない限り断る（pull を頼む）
/// - マージ済みにし、マージの時点を記録する
/// - 子の分岐元を、マージされたブランチの分岐元に付け替え、載せ替えを頼む（オーケストレーターが行う）
/// - 残っている Epic・Change を後継のブランチへ付け替える（後継は `successor`、無ければ子が 1 つならその子）
pub fn confirm_merged(
    board: &Board,
    p: &Project,
    f: &Feature,
    successor: Option<&str>,
    force: bool,
    by: &str,
) -> Result<String, String> {
    if f.is_trunk() || f.state.is_finished() {
        return Err(format!("{} は{}です", f.name, f.state_label()));
    }
    let repo = project_repo(p)?;
    let parent = f
        .parent_id
        .map(|id| board.get_feature(id))
        .transpose()
        .map_err(e)?
        .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))?;
    let head = repo.rev(&format!("refs/heads/{}", f.name)).map_err(e)?;
    let merged = repo.branch_merged_into(&parent.name, &f.name).map_err(e)?;
    if merged.is_none() && !force {
        return Err(format!(
            "手元の {} に {} の中身が入っていません。人間に {} を最新にしてもらってから（git pull。ccc2 は fetch しません）、もう一度知らせてください。入っていないままマージ済みにするなら force=true（子は載せ替えません）",
            parent.name, f.name, parent.name
        ));
    }
    let kids = children(board, f)?;
    let (epics, changes) = targeting(board, &f.name)?;
    let succ: Option<Feature> = match successor.map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => {
            let s = find(board, p, n)?;
            if s.id == f.id || s.state.is_finished() {
                return Err(format!("後継に {} は選べません", s.name));
            }
            Some(s)
        }
        None if kids.len() == 1 => Some(kids[0].clone()),
        None => None,
    };
    let leftovers = !epics.is_empty() || !changes.is_empty();
    if leftovers && succ.is_none() {
        return Err(format!(
            "{} に動いている Epic（{}）か片付いていない Change（{}）が残っています。後継のブランチを successor で選んでください（子のフィーチャーブランチ: {}）",
            f.name,
            ids(&epics.iter().map(|x| x.id).collect::<Vec<_>>()),
            ids(&changes.iter().map(|c| c.id).collect::<Vec<_>>()),
            if kids.is_empty() {
                "無し。feature_create で作ってください".to_string()
            } else {
                kids.iter()
                    .map(|k| k.name.clone())
                    .collect::<Vec<_>>()
                    .join("・")
            }
        ));
    }
    board
        .set_feature_state(f.id, FeatureState::Merged, Some(&head))
        .map_err(e)?;
    let mut parts = vec![format!(
        "{} をマージ済みにしました（マージの時点 {}。{}）",
        f.name,
        &head[..head.len().min(10)],
        merged.map_or("手元の分岐元にはまだ入っていません", |m| m
            .label())
    )];
    if let Some(s) = &succ
        && leftovers
    {
        let (moved_e, moved_c) = board.retarget(&f.name, &s.name).map_err(e)?;
        let mut what = vec![];
        if !moved_e.is_empty() {
            what.push(format!("Epic {}", ids(&moved_e)));
        }
        if !moved_c.is_empty() {
            what.push(format!("成果（Change）{}", ids(&moved_c)));
        }
        parts.push(format!(
            "残っていた {} の当て先を {} に付け替えました",
            what.join("・"),
            s.name
        ));
    }
    for k in &kids {
        board
            .set_feature_fork(
                k.id,
                Some(parent.id),
                k.fork_rev.as_deref().unwrap_or(&head),
            )
            .map_err(e)?;
        if merged.is_some() {
            board
                .set_meta(&format!("{RESTACK_REQUEST}{}", k.id), by)
                .map_err(e)?;
        }
    }
    if !kids.is_empty() {
        parts.push(format!(
            "子のフィーチャーブランチ {} の分岐元を {} にしました{}",
            kids.iter().map(|k| k.name.clone()).collect::<Vec<_>>().join("・"),
            parent.name,
            if merged.is_some() {
                "。ccc2 が載せ替えて、結果を知らせます"
            } else {
                "（まだ載せ替えていません。分岐元を最新にしてから feature_restack で載せ替えてください）"
            }
        ));
    }
    let text = parts.join("。");
    board
        .add_message(&NewMessage {
            notify_main: by != "main",
            author: by.into(),
            kind: if by == "human" {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            ..msg(
                None,
                MessageKind::System,
                text.clone(),
                format!("feature:{}", f.id),
                false,
            )
        })
        .map_err(e)?;
    Ok(text)
}

/// 分岐元の今の先頭への載せ替えを頼む（オーケストレーターが行う）。
pub fn request_restack(board: &Board, f: &Feature, by: &str) -> Result<String, String> {
    if f.is_trunk() || f.state.is_finished() {
        return Err(format!(
            "{} は{}なので載せ替えません",
            f.name,
            f.state_label()
        ));
    }
    board
        .set_meta(&format!("{RESTACK_REQUEST}{}", f.id), by)
        .map_err(e)?;
    Ok(format!(
        "{} を分岐元の今の先頭へ載せ替えるよう頼みました。ccc2 が行い、結果を知らせます",
        f.name
    ))
}

/// 載せ替えの結果。
#[derive(Debug, Default)]
pub struct RestackReport {
    /// 知らせた文（Main session と画面に知らせたもの）
    pub texts: Vec<String>,
    /// まだ終わっていない（未コミットの変更で待っている）ので、頼みを残す
    pub retry: bool,
}

/// フィーチャーブランチ `f` を分岐元の今の先頭へ載せ替え、成功したら子（孫）も載せ替える（5.3）。
/// 衝突したら何も変えずに印を付け、直しの Epic を自動で起こす（2 回失敗したら起こさない）。
pub fn restack(board: &Board, f: &Feature) -> Result<RestackReport, String> {
    let mut out = RestackReport::default();
    restack_one(board, f, &mut out)?;
    Ok(out)
}

fn restack_one(board: &Board, f: &Feature, out: &mut RestackReport) -> Result<(), String> {
    if f.conflict.is_some() || f.state.is_finished() || f.is_trunk() {
        return Ok(());
    }
    let p = f
        .project_id
        .map(|id| board.get_project(id))
        .transpose()
        .map_err(e)?
        .ok_or_else(|| format!("{} の Project が分かりません", f.name))?;
    let repo = project_repo(&p)?;
    let parent = f
        .parent_id
        .map(|id| board.get_feature(id))
        .transpose()
        .map_err(e)?
        .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))?;
    let fork = match &f.fork_rev {
        Some(r) => r.clone(),
        None => repo.merge_base(&parent.name, &f.name).map_err(e)?,
    };
    let stamp = ccc2_board::now_ms();
    let backup = format!(
        "refs/ccc/{}/restack/{}/{stamp}",
        board.board_id().map_err(e)?,
        f.name
    );
    let note = |body: String, notify: bool| {
        board.add_message(&msg(
            None,
            MessageKind::System,
            body,
            format!("feature:{}", f.id),
            notify,
        ))
    };
    match repo
        .restack_branch(&f.name, &fork, &parent.name, &backup)
        .map_err(e)?
    {
        Restack::UpToDate(_) => {}
        Restack::Done { old, new, onto } => {
            board
                .set_feature_fork(f.id, Some(parent.id), &onto)
                .map_err(e)?;
            let mut t = format!(
                "{} を {} の今の先頭の上に載せ替えました（{} → {}。古い先頭は {} に残しています）",
                f.name,
                parent.name,
                &old[..old.len().min(10)],
                &new[..new.len().min(10)],
                backup
            );
            if f.state == FeatureState::InReview {
                t.push_str("。レビュー待ちのブランチなので、人間に push し直し（force push）を頼んでください。ccc2 は push しません");
            }
            note(t.clone(), true).map_err(e)?;
            out.texts.push(t);
        }
        Restack::Dirty(dir, files) => {
            let key = format!("features.restack_dirty:{}", f.id);
            if board.get_meta(&key).map_err(e)?.is_none() {
                board.set_meta(&key, "1").map_err(e)?;
                let t = format!(
                    "{} を開いている {} に未コミットの変更があるため、載せ替えを待っています（{}）。人間に片付けを頼んでください。片付いたら自動で載せ替えます",
                    f.name,
                    dir.display(),
                    files.join(", ")
                );
                note(t.clone(), true).map_err(e)?;
                out.texts.push(t);
            }
            out.retry = true;
            return Ok(());
        }
        Restack::Conflict(c) => {
            let files = c.files.join(", ");
            board
                .set_feature_conflict(f.id, Some(&format!("{}（{files}）", c.commit)))
                .map_err(e)?;
            let started = start_restack_fix(board, &p, f, &parent, &fork, &files)?;
            let t = format!(
                "{} を {} の上に載せ替えようとして衝突しました（{files}。何も変えていません）。{started}",
                f.name, parent.name
            );
            note(t.clone(), true).map_err(e)?;
            out.texts.push(t);
            return Ok(());
        }
    }
    board
        .delete_meta(&format!("features.restack_dirty:{}", f.id))
        .map_err(e)?;
    let me = board.get_feature(f.id).map_err(e)?;
    for k in children(board, &me)? {
        restack_one(board, &k, out)?;
    }
    Ok(())
}

/// 同じ base の直しの Epic のうち、終わっていないもの・失敗（中止を含む）したものの数。
fn fix_epics(board: &Board, base: &str) -> Result<(Option<Epic>, i64), String> {
    let all: Vec<Epic> = board
        .list_epics()
        .map_err(e)?
        .into_iter()
        .filter(|x| x.base.as_deref() == Some(base))
        .collect();
    let running = all.iter().find(|x| !x.state.is_finished()).cloned();
    let failed = all
        .iter()
        .filter(|x| x.state.is_finished() && x.state != ccc2_board::EpicState::Done)
        .count() as i64;
    Ok((running, failed))
}

/// 載せ替えの衝突を直す Epic を起こす（すでに動いていれば、それを示す）。起こしたかの説明を返す。
fn start_restack_fix(
    board: &Board,
    p: &Project,
    f: &Feature,
    parent: &Feature,
    fork: &str,
    files: &str,
) -> Result<String, String> {
    let base = format!("restack:{}", f.id);
    let (running, failed) = fix_epics(board, &base)?;
    if let Some(r) = running {
        return Ok(format!("直しの Epic #{} が動いています", r.id));
    }
    if failed >= FIX_LIMIT {
        return Ok(format!(
            "直しの Epic が {failed} 回続けて失敗したので、自動では起こしません。人間の判断を待ってください（直すなら feature_restack で頼み直す前に、印を消す必要があります）"
        ));
    }
    let repo = project_repo(p)?;
    let head = repo.rev(&format!("refs/heads/{}", f.name)).map_err(e)?;
    board
        .set_meta(
            &format!("{RESTACK_FROM}{}", f.id),
            &format!("{fork} {head}"),
        )
        .map_err(e)?;
    let goal = format!(
        "フィーチャーブランチ {name} を、分岐元 {parent} の今の先頭の上に載せ替えようとして衝突しました（{files}）。\n\
         この worktree は {parent} の今の先頭から作ってあり、{name} の分岐の時点より後のコミットを積む途中（git cherry-pick の途中）です。\n\
         衝突を直して git add し、git cherry-pick --continue で最後まで積んでください（途中でまた止まったら同じように直します）。\n\
         両方の変更の意図が生きるようにします。どちらを残すかが目的から決まらない・片方が消した物をもう片方が直している・直した後にテストやビルドが通らず目的を変える必要がある、といった意味の判断が要るときは、ask で相談してください。\n\
         積み終えたら report_done で報告します。閉じると ccc2 が {name} をこの結果に動かします。",
        name = f.name,
        parent = parent.name
    );
    let ep = board
        .create_epic(&NewEpic {
            base: Some(base),
            cwd: p.dir.clone(),
            machine: p.host.clone(),
            project_id: Some(p.id),
            criteria: vec![
                "衝突をすべて解消し、cherry-pick を最後まで終えている".into(),
                "両方の変更の意図が生きている".into(),
            ],
            created_by: "ccc".into(),
            base_branch: Some(parent.name.clone()),
            ..NewEpic::new(format!("{} の載せ替えの衝突を解消", f.name), goal)
        })
        .map_err(e)?;
    Ok(format!("直しの Epic #{} を自動で起こしました", ep.id))
}

/// 載せ替えの直しの Epic が終わった: フィーチャーブランチをその結果に動かし、印を消して、子を載せ替える。
pub fn finish_restack_fix(board: &Board, epic: &Epic, feature_id: i64) -> Result<String, String> {
    let f = board.get_feature(feature_id).map_err(e)?;
    let p = f
        .project_id
        .map(|id| board.get_project(id))
        .transpose()
        .map_err(e)?
        .ok_or("Project が分かりません")?;
    let repo = project_repo(&p)?;
    let (Some(branch), Some(start)) = (&epic.branch, &epic.base_rev) else {
        return Err("直しの Epic に worktree のブランチがありません".into());
    };
    let new = repo.rev(&format!("refs/heads/{branch}")).map_err(e)?;
    let from = board
        .get_meta(&format!("{RESTACK_FROM}{}", f.id))
        .map_err(e)?
        .unwrap_or_default();
    let old = from.split_whitespace().nth(1).unwrap_or("").to_string();
    let now = repo.rev(&format!("refs/heads/{}", f.name)).map_err(e)?;
    if !old.is_empty() && now != old {
        return Err(format!(
            "{} が直しの間に動いたので、結果に動かしていません（feature_restack で載せ替え直してください）",
            f.name
        ));
    }
    let stamp = ccc2_board::now_ms();
    let backup = format!(
        "refs/ccc/{}/restack/{}/{stamp}",
        board.board_id().map_err(e)?,
        f.name
    );
    let wt_open = repo
        .worktree_of(&format!("refs/heads/{}", f.name))
        .map_err(e)?;
    if let Some(dir) = wt_open {
        return Err(format!(
            "{} を {} で開いているので、結果に動かしていません（閉じてから feature_restack で頼み直してください）",
            f.name,
            dir.display()
        ));
    }
    repo.update_ref(&backup, &now).map_err(e)?;
    repo.update_ref(&format!("refs/heads/{}", f.name), &new)
        .map_err(e)?;
    let parent_id = f.parent_id;
    board.set_feature_fork(f.id, parent_id, start).map_err(e)?;
    board.set_feature_conflict(f.id, None).map_err(e)?;
    board
        .delete_meta(&format!("{RESTACK_FROM}{}", f.id))
        .map_err(e)?;
    let me = board.get_feature(f.id).map_err(e)?;
    let mut texts = vec![format!(
        "Epic #{} で解消した結果に {} を動かしました（古い先頭は {backup}）",
        epic.id, f.name
    )];
    for k in children(board, &me)? {
        texts.extend(restack(board, &k)?.texts);
    }
    let text = texts.join("。");
    board
        .add_message(&msg(
            Some(epic.id),
            MessageKind::System,
            text.clone(),
            format!("feature:{}", f.id),
            true,
        ))
        .map_err(e)?;
    Ok(text)
}

/// 直しの理由。
pub enum FixWhy<'a> {
    /// 当て先の今の内容と衝突した（ファイル）
    Conflict(&'a str),
    /// マージの前のテストが落ちた（出力の末尾）
    TestFailed(&'a str),
}

/// Change の衝突・テストの失敗を直す Epic を起こす（すでに動いていれば Err でそれを示す）。
/// `limit` なら、続けて失敗した回数が上限に達していれば起こさない。
pub fn start_change_fix(
    board: &Board,
    c: &Change,
    why: FixWhy,
    note: &str,
    author: &str,
    limit: bool,
) -> Result<Epic, String> {
    let orig = c
        .epic_id
        .and_then(|t| board.get_epic(t).ok())
        .ok_or_else(|| format!("Change #{} の Epic が見つかりません", c.id))?;
    let project = orig
        .project_id
        .and_then(|p| board.get_project(p).ok())
        .ok_or_else(|| format!("Epic #{} は Project に属していません", orig.id))?;
    let base = format!("resolve:{}", c.id);
    let (running, failed) = fix_epics(board, &base)?;
    if let Some(t) = running {
        return Err(format!(
            "Change #{} の解消は、Epic #{} が進めています",
            c.id, t.id
        ));
    }
    if limit && failed + c.attempts >= FIX_LIMIT {
        return Err(format!(
            "Change #{} の解消が {} 回続けて失敗したので、自動では起こしません",
            c.id,
            failed + c.attempts
        ));
    }
    let target = ccc2_board::branch_label(&c.base_branch).to_string();
    let (what, crit) = match why {
        FixWhy::Conflict(files) => (
            format!("当て先 {target} の今の内容と衝突したため、マージできませんでした（{files}）"),
            "衝突しているファイルがすべて解消され、両方の変更の意図が生きている",
        ),
        FixWhy::TestFailed(tail) => (
            format!(
                "当て先 {target} の今の内容の上に積み直した結果で、マージの前のテストが落ちました。出力の末尾:\n```\n{tail}\n```"
            ),
            "マージの前のテスト（Project の設定）が通る",
        ),
    };
    let goal = format!(
        "Change #{}「{}」（Epic #{} の成果）を、{what}\n\
         この worktree は {target} の今の先頭から作ってあり、Change #{} の変更を合わせる途中（git merge の途中）です。\n\
         直して、両方の変更の意図が生きるようにしてください。終わったら git commit でコミットして report_done で報告してください。閉じると ccc2 がもう一度自動でマージします。\n\
         両方の変更が同じ動き・文章を違う向きに変えていてどちらを残すかが目的から決まらない・片方が消した物をもう片方が直している・直すには元の Epic の目的を変える必要がある・どちらかの Epic の完了条件を満たさなくなる、といった意味の判断が要るときは、ask で相談してください。{}",
        c.id,
        c.title,
        orig.id,
        c.id,
        if note.trim().is_empty() {
            String::new()
        } else {
            format!("\n\n補足: {}", note.trim())
        }
    );
    let crits = vec![crit.into(), "直した結果をコミットしてある".into()];
    let ep = board
        .create_epic(&NewEpic {
            base: Some(base),
            cwd: orig.cwd,
            machine: project.host.clone(),
            project_id: Some(project.id),
            criteria: crits,
            created_by: author.into(),
            base_branch: Some(c.base_branch.clone()).filter(|b| !b.is_empty()),
            ..NewEpic::new(format!("Change #{} の解消: {}", c.id, c.title), goal)
        })
        .map_err(e)?;
    Ok(ep)
}

/// マージの検知（5.1）。作業中・レビュー待ちのフィーチャーブランチ（分岐してから中身を積んだもの）の中身が手元の分岐元に入っていれば、自動でマージ済みに確定し、
/// 子の載せ替えを頼む（Main session と画面に知らせる）。後継が決まらないときは確定せず、同じ先頭について 1 度だけ聞く。
/// 知らせた文を返す。
pub fn detect_merged(board: &Board) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for f in
        board.list_features().map_err(e)?.into_iter().filter(|f| {
            !f.is_trunk() && matches!(f.state, FeatureState::Open | FeatureState::InReview)
        })
    {
        let Some(p) = f.project_id.and_then(|id| board.get_project(id).ok()) else {
            continue;
        };
        let Ok(repo) = project_repo(&p) else { continue };
        let Some(parent) = f.parent_id.and_then(|id| board.get_feature(id).ok()) else {
            continue;
        };
        if !branch_exists(&repo, &f.name) || !branch_exists(&repo, &parent.name) {
            continue;
        }
        let Some(head) = repo.try_rev(&format!("refs/heads/{}", f.name)) else {
            continue;
        };
        if f.merged_hint.as_deref() == Some(head.as_str()) {
            continue;
        }
        // 分岐してから何も積んでいないブランチは、分岐元の祖先なので「入った」ように見える。中身が積まれてから見る
        if f.fork_rev.as_deref() == Some(head.as_str())
            || repo
                .merge_base(&parent.name, &f.name)
                .is_ok_and(|mb| mb == head)
                && f.fork_rev.is_none()
        {
            continue;
        }
        if let Ok(Some(how)) = repo.branch_merged_into(&parent.name, &f.name) {
            board
                .set_feature_merged_hint(f.id, Some(&head))
                .map_err(e)?;
            // マージされたと分かったら自動で確定し、子の載せ替えまで行う（人間の判断。設計 5.1）。
            // 後継のブランチが決まらない（残っている Epic・成果があり、子が 1 つでない）ときだけ人間に聞く
            match confirm_merged(board, &p, &f, None, false, "ccc") {
                Ok(t) => {
                    out.push(format!(
                        "PR がマージされたので自動で確定しました（{}）。{t}",
                        how.label()
                    ));
                }
                Err(why) => {
                    let t = format!(
                        "{} の中身が手元の {} に入っているので、PR がマージされたようです（{}）。ただし自動では確定できませんでした: {why}。後継のブランチを決めて、画面の「マージを確定…」か feature_update(state=merged, successor=…) で確定してください",
                        f.name,
                        parent.name,
                        how.label()
                    );
                    board
                        .add_message(&msg(
                            None,
                            MessageKind::Decision,
                            t.clone(),
                            format!("feature:{}", f.id),
                            true,
                        ))
                        .map_err(e)?;
                    out.push(t);
                }
            }
        }
    }
    Ok(out)
}
