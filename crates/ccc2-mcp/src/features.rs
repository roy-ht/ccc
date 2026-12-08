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
/// 載せ替えの先（`features.restack_onto:<feature_id>`。値はコミット）。分岐元が GitHub でマージされ、
/// ccc2 が取ってきた分岐元の先頭へ手元の分岐元を進められなかったとき、その先頭の上に載せ替える
pub const RESTACK_ONTO: &str = "features.restack_onto:";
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

/// フィーチャーブランチの Project（無ければ Err）。
fn project_of(board: &Board, f: &Feature) -> Result<Project, String> {
    f.project_id
        .and_then(|id| board.get_project(id).ok())
        .ok_or_else(|| format!("{} の Project が分かりません", f.name))
}

/// 共有の印に合わせた後の記録で操作する（印で名前が変わったものも追う）。
fn fresh(board: &Board, f: &Feature) -> Result<Feature, String> {
    board.get_feature(f.id).map_err(e)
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
    crate::shared::with_shared(board, p, || {
        let p = board.get_project(p.id).map_err(e)?;
        create_feature_inner(board, &p, name, parent)
    })
}

/// PR に出した（レビュー待ち・凍結）にする。今の先頭を PR の時点として覚える。
pub fn mark_in_review(board: &Board, p: &Project, f: &Feature) -> Result<String, String> {
    crate::shared::with_shared(board, p, || {
        mark_in_review_inner(board, p, &fresh(board, f)?)
    })
}

/// 作業中に戻す（PR を閉じた・大きな直しが要る）。
pub fn mark_open(board: &Board, f: &Feature) -> Result<String, String> {
    let p = project_of(board, f)?;
    crate::shared::with_shared(board, &p, || mark_open_inner(board, &fresh(board, f)?))
}

/// 削除する（`abandon_inner` の説明を参照）。
pub fn abandon(board: &Board, f: &Feature) -> Result<String, String> {
    let p = project_of(board, f)?;
    crate::shared::with_shared(board, &p, || abandon_inner(board, &fresh(board, f)?))
}

/// 削除したフィーチャーブランチを戻す（`restore_inner` の説明を参照）。
pub fn restore(board: &Board, f: &Feature) -> Result<String, String> {
    let p = project_of(board, f)?;
    crate::shared::with_shared(board, &p, || restore_inner(board, &fresh(board, f)?))
}

/// PR がマージされたと確定する（`confirm_merged_inner` の説明を参照）。
/// ほかのアカウントがすでに確定していれば（共有の印で分かる）、git は触らず、自分の Epic・成果の付け替えだけを行う。
pub fn confirm_merged(
    board: &Board,
    p: &Project,
    f: &Feature,
    successor: Option<&str>,
    force: bool,
    by: &str,
) -> Result<String, String> {
    crate::shared::with_shared(board, p, || {
        let f = fresh(board, f)?;
        if f.state == FeatureState::Merged {
            return retarget_after_merge(board, p, &f, successor);
        }
        confirm_merged_inner(board, p, &f, successor, force, by, None)
    })
}

/// GitHub でマージされた PR のブランチ `f` を、ccc2 が GitHub から取ってきた分岐元（`fetched` の ref）で確定する。
/// 手元の分岐元は、安全なとき（GitHub の先頭へ前に進めるだけで済み、開いている作業ディレクトリに
/// コミットしていない変更が無い）だけ fast-forward で進める。進めなかったら、確定と子の載せ替えは取ってきた先頭で行う。
/// （確定の文, 手元の分岐元を進めなかった理由）を返す。確定できなければ Err（理由）。
pub fn confirm_merged_fetched(
    board: &Board,
    p: &Project,
    f: &Feature,
    fetched: &str,
    by: &str,
) -> Result<(String, Option<String>), String> {
    crate::shared::with_shared(board, p, || {
        let f = fresh(board, f)?;
        if f.state.is_finished() {
            return Ok((format!("{} はもう{}です", f.name, f.state_label()), None));
        }
        let repo = project_repo(p)?;
        let parent = f
            .parent_id
            .map(|id| board.get_feature(id))
            .transpose()
            .map_err(e)?
            .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))?;
        let to = repo.rev(fetched).map_err(e)?;
        let not_advanced = advance_trunk(&repo, &parent.name, &to)?;
        let onto = not_advanced.as_ref().map(|_| fetched);
        let t = confirm_merged_inner(board, p, &f, None, false, by, onto)?;
        Ok((t, not_advanced))
    })
}

/// 載せ替えの先（`features.restack_onto:` の印）。手元の分岐元がもうその先頭を含んでいれば印を消して None
/// （手元の分岐元の今の先頭へ載せ替える）。
fn restack_onto(
    board: &Board,
    repo: &Repo,
    f: &Feature,
    parent: &Feature,
) -> Result<Option<String>, String> {
    let key = format!("{RESTACK_ONTO}{}", f.id);
    let Some(o) = board.get_meta(&key).map_err(e)? else {
        return Ok(None);
    };
    if repo.try_rev(&o).is_none()
        || repo
            .is_ancestor(&o, &format!("refs/heads/{}", parent.name))
            .unwrap_or(false)
    {
        board.delete_meta(&key).map_err(e)?;
        return Ok(None);
    }
    Ok(Some(o))
}

/// 手元のブランチ `name` を `to` へ fast-forward で進める。進めなかったら理由を返す。
pub(crate) fn advance_trunk(repo: &Repo, name: &str, to: &str) -> Result<Option<String>, String> {
    let full = format!("refs/heads/{name}");
    let Some(from) = repo.try_rev(&full) else {
        return Ok(Some(format!("手元に {name} がありません")));
    };
    if from == to {
        return Ok(None);
    }
    if !repo.is_ancestor(&from, to).map_err(e)? {
        return Ok(Some(format!(
            "手元の {name} に GitHub に無いコミットがあり、前に進めるだけでは済みません"
        )));
    }
    if let Some(dir) = repo.worktree_of(&full).map_err(e)? {
        let files = Repo { root: dir.clone() }.uncommitted().map_err(e)?;
        if !files.is_empty() {
            return Ok(Some(format!(
                "{name} を開いている {} にコミットしていない変更があります（{}）",
                dir.display(),
                files.join(", ")
            )));
        }
    }
    Ok(match repo.advance_branch(name, &from, to).map_err(e)? {
        ccc2_stack::Advance::Done => None,
        ccc2_stack::Advance::Dirty(dir, files) => Some(format!(
            "{name} を開いている {} に進めると上書きされる変更があります（{}）",
            dir.display(),
            files.join(", ")
        )),
        ccc2_stack::Advance::Moved => Some(format!("{name} が途中で動きました")),
    })
}

/// フィーチャーブランチ `f` を分岐元の今の先頭へ載せ替え、成功したら子（孫）も載せ替える（5.3）。
/// 共有の印に合わせた後の分岐の時点を使うので、ほかのアカウントが載せ替え済みなら何もしない。
pub fn restack(board: &Board, f: &Feature) -> Result<RestackReport, String> {
    restack_noted(board, f, None)
}

/// `restack` と同じ。`base_note`（base を GitHub の最新にしたかの文。`base_sync::before_restack`）を、
/// このブランチの載せ替えの知らせに添える。
pub fn restack_noted(
    board: &Board,
    f: &Feature,
    base_note: Option<&str>,
) -> Result<RestackReport, String> {
    let p = project_of(board, f)?;
    crate::shared::with_shared(board, &p, || {
        let mut out = RestackReport::default();
        restack_one(board, &fresh(board, f)?, base_note, &mut out)?;
        Ok(out)
    })
}

/// 載せ替えの直しの Epic が終わった（`finish_restack_fix_inner` の説明を参照）。
pub fn finish_restack_fix(board: &Board, epic: &Epic, feature_id: i64) -> Result<String, String> {
    let f = board.get_feature(feature_id).map_err(e)?;
    let p = project_of(board, &f)?;
    crate::shared::with_shared(board, &p, || {
        finish_restack_fix_inner(board, epic, feature_id)
    })
}

/// ほかのアカウントがマージ済みにしたブランチに残っている、自分の Epic・成果を後継へ付け替える。
fn retarget_after_merge(
    board: &Board,
    p: &Project,
    f: &Feature,
    successor: Option<&str>,
) -> Result<String, String> {
    let (es, cs) = targeting_ids(board, f)?;
    if es.is_empty() && cs.is_empty() {
        return Err(format!("{} はもうマージ済みです", f.name));
    }
    let Some(n) = successor.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(format!(
            "{} はもうマージ済みですが、Epic（{}）か Change（{}）が残っています。successor で後継のブランチを選んでください",
            f.name,
            ids(&es),
            ids(&cs)
        ));
    };
    let s = find(board, p, n)?;
    if s.id == f.id || s.state.is_finished() {
        return Err(format!("後継に {} は選べません", s.name));
    }
    let (me, mc) = board.retarget(f, &s.name).map_err(e)?;
    Ok(format!(
        "{} はもうマージ済みです。残っていた Epic {}・成果（Change）{} の当て先を {} に付け替えました",
        f.name,
        ids(&me),
        ids(&mc),
        s.name
    ))
}

/// そのブランチに当たっている終わっていない Epic と、片付いていない Change の番号。
pub fn targeting_ids(board: &Board, f: &Feature) -> Result<(Vec<i64>, Vec<i64>), String> {
    let (es, cs) = targeting(board, f)?;
    Ok((
        es.iter().map(|x| x.id).collect(),
        cs.iter().map(|c| c.id).collect(),
    ))
}

/// 作る本体。
/// 同じ名前のブランチがすでにあれば、それを管理に入れる（分岐の時点は分岐元との merge-base）。
/// `parent` の既定は default ブランチ（幹）。
fn create_feature_inner(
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
fn mark_in_review_inner(board: &Board, p: &Project, f: &Feature) -> Result<String, String> {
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
fn mark_open_inner(board: &Board, f: &Feature) -> Result<String, String> {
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
fn abandon_inner(board: &Board, f: &Feature) -> Result<String, String> {
    if f.is_trunk() || f.state.is_finished() {
        return Err(format!(
            "{} は{}なので削除できません",
            f.name,
            f.state_label()
        ));
    }
    let (epics, changes) = targeting(board, f)?;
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
fn restore_inner(board: &Board, f: &Feature) -> Result<String, String> {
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

/// そのブランチに当たっている終わっていない Epic と、片付いていない Change（同じ Project のものだけ）。
fn targeting(board: &Board, f: &Feature) -> Result<(Vec<Epic>, Vec<Change>), String> {
    board.feature_targets(f).map_err(e)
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
fn confirm_merged_inner(
    board: &Board,
    p: &Project,
    f: &Feature,
    successor: Option<&str>,
    force: bool,
    by: &str,
    onto: Option<&str>,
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
    // `onto`: ccc2 が GitHub から取ってきた分岐元（手元の分岐元を進められなかったとき）。無ければ手元の分岐元
    let base_rev = onto.unwrap_or(&parent.name);
    let merged = repo.branch_merged_into(base_rev, &f.name).map_err(e)?;
    if merged.is_none() && onto.is_some() {
        return Err(format!(
            "GitHub から取ってきた {} に {} の中身が入っていません",
            parent.name, f.name
        ));
    }
    if merged.is_none() && !force {
        return Err(format!(
            "手元の {} に {} の中身が入っていません。人間に {} を最新にしてもらってから（git pull。ccc2 は fetch しません）、もう一度知らせてください。入っていないままマージ済みにするなら force=true（子は載せ替えません）",
            parent.name, f.name, parent.name
        ));
    }
    let kids = children(board, f)?;
    let (epics, changes) = targeting(board, f)?;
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
        let (moved_e, moved_c) = board.retarget(f, &s.name).map_err(e)?;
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
            if let Some(o) = onto {
                board
                    .set_meta(&format!("{RESTACK_ONTO}{}", k.id), &repo.rev(o).map_err(e)?)
                    .map_err(e)?;
            }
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
            if merged.is_some() && onto.is_some() {
                "。ccc2 が GitHub から取ってきた分岐元の先頭の上に載せ替えて、結果を知らせます"
            } else if merged.is_some() {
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
    let github = f
        .project_id
        .and_then(|id| board.project_github(id).ok())
        .is_some_and(|g| g.enabled);
    Ok(format!(
        "{} を分岐元の今の先頭へ載せ替えるよう頼みました。{}ccc2 が行い、結果を知らせます",
        f.name,
        if github {
            "GitHub から分岐元を取ってきて最新にしてから、"
        } else {
            ""
        }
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
fn restack_one(
    board: &Board,
    f: &Feature,
    base_note: Option<&str>,
    out: &mut RestackReport,
) -> Result<(), String> {
    // 直しの Epic の結果を入れられずに残っていれば、載せ替え直さずにそれを入れる（同じ衝突をもう一度直させない）
    if let Some((epic_id, new, start)) = pending_result(board, f.id) {
        let repo = project_repo(&project_of(board, f)?)?;
        if f.state.is_finished() {
            return clear_result(board, &repo, f);
        }
        match apply_restack_result(board, &repo, f, epic_id, &new, &start) {
            Ok(t) => out.texts.push(t),
            // まだ開いている: 頼みを残して、空くのを待つ（知らせは止まったときに 1 度だけ）
            Err(_) if pending_result(board, f.id).is_some() => out.retry = true,
            Err(x) => return Err(x),
        }
        return Ok(());
    }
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
        let body = match base_note {
            Some(b) => format!("{body}\n（base: {b}）"),
            None => body,
        };
        board.add_message(&msg(
            None,
            MessageKind::System,
            body,
            format!("feature:{}", f.id),
            notify,
        ))
    };
    let onto = restack_onto(board, &repo, f, &parent)?;
    let onto_name = match &onto {
        Some(r) => format!(
            "GitHub から取ってきた {} の先頭 {}",
            parent.name,
            &r[..r.len().min(10)]
        ),
        None => format!("{} の今の先頭", parent.name),
    };
    let result = repo
        .restack_branch(
            &f.name,
            &fork,
            onto.as_deref().unwrap_or(&parent.name),
            &backup,
        )
        .map_err(e)?;
    // 載せ替えの先の印は、載せ替えが済むまで残す（衝突の直しも、その先頭を基準にする）
    if matches!(result, Restack::UpToDate(_) | Restack::Done { .. }) {
        board
            .delete_meta(&format!("{RESTACK_ONTO}{}", f.id))
            .map_err(e)?;
    }
    match result {
        Restack::UpToDate(_) => {}
        Restack::Done { old, new, onto } => {
            board
                .set_feature_fork(f.id, Some(parent.id), &onto)
                .map_err(e)?;
            let mut t = format!(
                "{} を {onto_name} の上に載せ替えました（{} → {}。古い先頭は {} に残しています）",
                f.name,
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
            // 衝突の見立て（手元の git だけで作る。作れなくても載せ替えの扱いは変えない）
            let base_label = match &onto {
                Some(_) => format!("GitHub の {}", parent.name),
                None => format!("手元の {}", parent.name),
            };
            let triage = repo
                .conflict_triage(
                    onto.as_deref()
                        .unwrap_or(&format!("refs/heads/{}", parent.name)),
                    &format!("refs/heads/{}", f.name),
                    &base_label,
                    &f.name,
                )
                .ok()
                .flatten();
            let started = start_restack_fix(
                board,
                &p,
                f,
                &parent,
                &fork,
                &files,
                onto.as_deref(),
                triage.as_ref(),
            )?;
            let t = format!(
                "{} を {onto_name} の上に載せ替えようとして衝突しました（{files}。何も変えていません）。{started}{}",
                f.name,
                triage
                    .as_ref()
                    .map(|t| format!("\n{}", t.text()))
                    .unwrap_or_default()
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
        restack_one(board, &k, None, out)?;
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
/// `triage`（衝突の見立て）があれば goal に入れ、人間が決めることがあれば完了条件に足す。
#[allow(clippy::too_many_arguments)]
fn start_restack_fix(
    board: &Board,
    p: &Project,
    f: &Feature,
    parent: &Feature,
    fork: &str,
    files: &str,
    onto: Option<&str>,
    triage: Option<&ccc2_stack::Triage>,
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
            &match onto {
                Some(o) => format!("{fork} {head} {o}"),
                None => format!("{fork} {head}"),
            },
        )
        .map_err(e)?;
    let at = match onto {
        Some(o) => format!(
            "GitHub から ccc2 が取ってきた {} の先頭 {}（手元の {} はまだ古いまま）",
            parent.name,
            &o[..o.len().min(10)],
            parent.name
        ),
        None => format!("{} の今の先頭", parent.name),
    };
    let goal = format!(
        "フィーチャーブランチ {name} を、分岐元 {at} の上に載せ替えようとして衝突しました（{files}）。\n\
         この worktree は {at} から作ってあり、{name} の分岐の時点より後のコミットを積む途中（git cherry-pick の途中）です。\n\
         衝突を直して git add し、git cherry-pick --continue で最後まで積んでください（途中でまた止まったら同じように直します）。\n\
         {name} にマージのコミット（ほかのブランチの取り込み）があれば、第 1 親からの差分として積んでいます（取り込んだ側の親は、閉じるときに ccc2 が付け直します）。\n\
         両方の変更の意図が生きるようにします。どちらを残すかが目的から決まらない・片方が消した物をもう片方が直している・直した後にテストやビルドが通らず目的を変える必要がある、といった意味の判断が要るときは、ask で相談してください。\n\
         積み終えたら report_done で報告します。閉じると ccc2 が {name} をこの結果に動かします。",
        name = f.name,
    );
    let mut criteria = vec![
        "衝突をすべて解消し、cherry-pick を最後まで終えている".to_string(),
        "両方の変更の意図が生きている".to_string(),
    ];
    let goal = match triage {
        Some(t) => {
            let mut g = format!(
                "{goal}\n\n## ccc2 の見立て（手元の git だけで作った見込み。実際の衝突は cherry-pick の途中で確かめる）\n{}",
                t.text()
            );
            if t.needs_human() {
                g.push_str(
                    "\n「人間が決めることの候補」は、ask で人間に確かめてから直し、report_done の open_decisions（kind=choice）にも 1 件ずつ出してください。機械的に直せるものは、そのまま直してかまいません。",
                );
                criteria.push(
                    "見立ての「人間が決めることの候補」を人間に確かめ、report_done の open_decisions に出している"
                        .into(),
                );
            }
            g
        }
        None => goal,
    };
    let ep = board
        .create_epic(&NewEpic {
            base: Some(base),
            cwd: p.dir.clone(),
            machine: p.host.clone(),
            project_id: Some(p.id),
            criteria,
            created_by: "ccc".into(),
            base_branch: Some(parent.name.clone()),
            ..NewEpic::new(format!("{} の載せ替えの衝突を解消", f.name), goal)
        })
        .map_err(e)?;
    Ok(format!("直しの Epic #{} を自動で起こしました", ep.id))
}

/// 載せ替えの直しの Epic が終わった: フィーチャーブランチをその結果に動かし、印を消して、子を載せ替える。
fn finish_restack_fix_inner(board: &Board, epic: &Epic, feature_id: i64) -> Result<String, String> {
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
    apply_restack_result(board, &repo, &f, epic.id, &new, start)
}

/// 直しの Epic の結果を、ブランチが作業ディレクトリで開かれていて入れられなかった印
/// （`features.restack_result:<feature_id>`。値は `<Epic の番号> <結果のコミット> <分岐の時点>`）。
/// 結果のコミットは `refs/ccc/<board>/restack-result/<ブランチ>` にも置いて、Epic のブランチを片付けても消えないようにする。
/// 印があるあいだは載せ替えの頼みを残し、作業ディレクトリが空いたら（ほかのブランチに切り替えたら）自動で入れる。
/// feature_restack で頼み直したときも、載せ替え直さずにこの結果を入れる（同じ衝突をもう一度直させない）。
pub const RESTACK_RESULT: &str = "features.restack_result:";

/// 入れられなかった直しの結果（Epic の番号・結果のコミット・分岐の時点）。
pub fn pending_result(board: &Board, fid: i64) -> Option<(i64, String, String)> {
    let v = board.get_meta(&format!("{RESTACK_RESULT}{fid}")).ok()??;
    let mut it = v.split_whitespace();
    Some((
        it.next()?.parse().ok()?,
        it.next()?.to_string(),
        it.next()?.to_string(),
    ))
}

fn result_ref(board: &Board, f: &Feature) -> Result<String, String> {
    Ok(format!(
        "refs/ccc/{}/restack-result/{}",
        board.board_id().map_err(e)?,
        f.name
    ))
}

/// 印を消す（結果の ref も消す）。
fn clear_result(board: &Board, repo: &Repo, f: &Feature) -> Result<(), String> {
    if let Ok(r) = result_ref(board, f)
        && repo.try_rev(&r).is_some()
    {
        let _ = repo.delete_ref(&r);
    }
    board
        .delete_meta(&format!("{RESTACK_RESULT}{}", f.id))
        .map_err(e)
}

/// 直しの Epic `epic_id` の結果 `new`（分岐の時点 `start`）にフィーチャーブランチを動かし、印を消して、子を載せ替える。
/// ブランチを作業ディレクトリで開いていれば、人間の作業ディレクトリには触らず、結果を印に残して Err（切り替え方の案内付き）。
fn apply_restack_result(
    board: &Board,
    repo: &Repo,
    f: &Feature,
    epic_id: i64,
    new: &str,
    start: &str,
) -> Result<String, String> {
    let from = board
        .get_meta(&format!("{RESTACK_FROM}{}", f.id))
        .map_err(e)?
        .unwrap_or_default();
    let old = from.split_whitespace().nth(1).unwrap_or("").to_string();
    let now = repo.rev(&format!("refs/heads/{}", f.name)).map_err(e)?;
    if !old.is_empty() && now != old {
        clear_result(board, repo, f)?;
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
        let keep = result_ref(board, f)?;
        repo.update_ref(&keep, new).map_err(e)?;
        board
            .set_meta(
                &format!("{RESTACK_RESULT}{}", f.id),
                &format!("{epic_id} {new} {start}"),
            )
            .map_err(e)?;
        // 作業ディレクトリが空くまで、オーケストレーターが頼みを残して見回る
        board
            .set_meta(&format!("{RESTACK_REQUEST}{}", f.id), "ccc")
            .map_err(e)?;
        let parent = f
            .parent_id
            .and_then(|id| board.get_feature(id).ok())
            .map(|x| x.name)
            .unwrap_or_else(|| "<ほかのブランチ>".into());
        let d = dir.display();
        return Err(format!(
            "{} を {d} で開いているので、Epic #{epic_id} の解消の結果（{}）にまだ動かしていません。結果は {keep} に残しました。\n\
             {d} でほかのブランチに切り替えると、ccc2 が自動でこの結果に動かします（feature_restack で頼み直しても、この結果を使います。同じ衝突をもう一度直す Epic は起こしません）。\n\
             切り替えのコマンドの例: git -C '{d}' switch {parent}（コミットしていない変更があれば、先にコミットするか退避してください。ブランチを持たずに空けるなら git -C '{d}' switch --detach）",
            f.name,
            &new[..new.len().min(10)],
        ));
    }
    // 元のブランチのマージのコミットが取り込んでいた側の親を付け直す（直しの準備は第 1 親からの差分だけを積むため）
    let fork = from.split_whitespace().next().unwrap_or("");
    let new = if fork.is_empty() || old.is_empty() {
        new.to_string()
    } else {
        repo.restore_imported_parents(fork, &old, start, new)
            .map_err(e)?
    };
    repo.update_ref(&backup, &now).map_err(e)?;
    repo.update_ref(&format!("refs/heads/{}", f.name), &new)
        .map_err(e)?;
    let parent_id = f.parent_id;
    board.set_feature_fork(f.id, parent_id, start).map_err(e)?;
    board.set_feature_conflict(f.id, None).map_err(e)?;
    board
        .delete_meta(&format!("{RESTACK_FROM}{}", f.id))
        .map_err(e)?;
    board
        .delete_meta(&format!("{RESTACK_ONTO}{}", f.id))
        .map_err(e)?;
    clear_result(board, repo, f)?;
    let me = board.get_feature(f.id).map_err(e)?;
    let mut texts = vec![format!(
        "Epic #{epic_id} で解消した結果に {} を動かしました（古い先頭は {backup}）",
        f.name
    )];
    for k in children(board, &me)? {
        texts.extend(restack(board, &k)?.texts);
    }
    let text = texts.join("。");
    board
        .add_message(&msg(
            Some(epic_id),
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
    let ids: Vec<(i64, Option<i64>)> = board
        .list_features()
        .map_err(e)?
        .into_iter()
        .filter(|f| !f.is_trunk() && matches!(f.state, FeatureState::Open | FeatureState::InReview))
        .map(|f| (f.id, f.project_id))
        .collect();
    for (id, pid) in ids {
        let Some(p) = pid.and_then(|id| board.get_project(id).ok()) else {
            continue;
        };
        // ほかのアカウントと同時に確定しないよう、印を開いて（ロックの中で）確かめる。取れなければ次の見回りで
        let _ = crate::shared::with_shared(board, &p, || detect_one(board, &p, id, &mut out));
    }
    out.extend(detect_contained(board)?);
    Ok(out)
}

fn detect_one(board: &Board, p: &Project, id: i64, out: &mut Vec<String>) -> Result<(), String> {
    let f = board.get_feature(id).map_err(e)?;
    // 共有の印に合わせたら、ほかのアカウントがもう確定していることがある
    if f.is_trunk() || !matches!(f.state, FeatureState::Open | FeatureState::InReview) {
        return Ok(());
    }
    let Ok(repo) = project_repo(p) else {
        return Ok(());
    };
    let Some(parent) = f.parent_id.and_then(|id| board.get_feature(id).ok()) else {
        return Ok(());
    };
    if !branch_exists(&repo, &f.name) || !branch_exists(&repo, &parent.name) {
        return Ok(());
    }
    let Some(head) = repo.try_rev(&format!("refs/heads/{}", f.name)) else {
        return Ok(());
    };
    if f.merged_hint.as_deref() == Some(head.as_str()) {
        return Ok(());
    }
    // 分岐してから何も積んでいないブランチは、分岐元の祖先なので「入った」ように見える。中身が積まれてから見る
    if f.fork_rev.as_deref() == Some(head.as_str())
        || repo
            .merge_base(&parent.name, &f.name)
            .is_ok_and(|mb| mb == head)
            && f.fork_rev.is_none()
    {
        return Ok(());
    }
    if let Ok(Some(how)) = repo.branch_merged_into(&parent.name, &f.name) {
        board
            .set_feature_merged_hint(f.id, Some(&head))
            .map_err(e)?;
        // マージされたと分かったら自動で確定し、子の載せ替えまで行う（人間の判断。設計 5.1）。
        // 後継のブランチが決まらない（残っている Epic・成果があり、子が 1 つでない）ときだけ人間に聞く
        match confirm_merged_inner(board, p, &f, None, false, "ccc", None) {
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
    Ok(())
}

/// 先祖のブランチか（`a` の分岐元をたどると `b` に着く）。
fn descends_from(board: &Board, a: &Feature, b: i64) -> bool {
    let mut cur = a.parent_id;
    let mut n = 0;
    while let Some(id) = cur {
        if id == b {
            return true;
        }
        n += 1;
        if n > 64 {
            return false;
        }
        cur = board.get_feature(id).ok().and_then(|f| f.parent_id);
    }
    false
}

/// 中身が別の作業中のブランチに入りきっているブランチ（どちらも中身を積んだもの）を見分けて、
/// 「マージされたようです」と同じ形で 1 度だけ知らせる（同じ先頭では 2 度知らせない）。自動では確定しない。
/// 木の上で子孫のブランチ（子は親の中身を持つのがふつう）は除く。
pub fn detect_contained(board: &Board) -> Result<Vec<String>, String> {
    let mut out = vec![];
    let all = board.list_features().map_err(e)?;
    let active: Vec<&Feature> = all
        .iter()
        .filter(|f| !f.is_trunk() && matches!(f.state, FeatureState::Open | FeatureState::InReview))
        .collect();
    for f in &active {
        let Some(p) = f.project_id.and_then(|id| board.get_project(id).ok()) else {
            continue;
        };
        let Ok(repo) = project_repo(&p) else { continue };
        let Some(head) = repo.try_rev(&format!("refs/heads/{}", f.name)) else {
            continue;
        };
        // 分岐してから何も積んでいないものは見ない
        if f.fork_rev.as_deref() == Some(head.as_str()) {
            continue;
        }
        let key = format!("features.contained:{}", f.id);
        if board.get_meta(&key).map_err(e)?.as_deref() == Some(head.as_str()) {
            continue;
        }
        let Some(g) = active.iter().find(|g| {
            g.id != f.id
                && g.project_id == f.project_id
                && !descends_from(board, g, f.id)
                && repo
                    .try_rev(&format!("refs/heads/{}", g.name))
                    .is_some_and(|gh| gh != head && repo.is_ancestor(&head, &gh).unwrap_or(false))
        }) else {
            continue;
        };
        board.set_meta(&key, &head).map_err(e)?;
        let t = format!(
            "{f} の中身はすべて {g} に入っているので、{g} にマージされたようです（{f} の先頭 {h} が {g} の祖先）。{g} が {f} の上に積んだものなら feature_update(feature={g}, parent={f}) で分岐元を付け替え、{f} が要らなければ削除してください（自動では何もしません）",
            f = f.name,
            g = g.name,
            h = &head[..head.len().min(10)],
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
    Ok(out)
}

/// 分岐元を付け替える（木を直す）。分岐の時点は、新しい分岐元との merge-base にする。
/// 自分の子孫・終わったブランチ・git に無いブランチは分岐元にできない。
pub fn reparent(board: &Board, p: &Project, f: &Feature, parent: &str) -> Result<String, String> {
    crate::shared::with_shared(board, p, || {
        let f = fresh(board, f)?;
        if f.is_trunk() || f.state.is_finished() {
            return Err(format!(
                "{} は{}なので、分岐元を付け替えられません",
                f.name,
                f.state_label()
            ));
        }
        let to = find(board, p, parent)?;
        if to.id == f.id || descends_from(board, &to, f.id) {
            return Err(format!(
                "{} は {} 自身かその子孫なので、分岐元にできません",
                to.name, f.name
            ));
        }
        if to.state.is_finished() {
            return Err(format!("{} は{}です", to.name, to.state_label()));
        }
        let repo = project_repo(p)?;
        if !branch_exists(&repo, &to.name) {
            return Err(format!("{} は git にありません", to.name));
        }
        let fork = if branch_exists(&repo, &f.name) {
            repo.merge_base(&to.name, &f.name).map_err(e)?
        } else {
            f.fork_rev.clone().unwrap_or_default()
        };
        let old = f
            .parent_id
            .and_then(|id| board.get_feature(id).ok())
            .map(|x| x.name)
            .unwrap_or_else(|| "-".into());
        board
            .set_feature_fork(f.id, Some(to.id), &fork)
            .map_err(e)?;
        Ok(format!(
            "{} の分岐元を {old} から {} に付け替えました（分岐の時点 {}。ブランチの中身は変えていません）",
            f.name,
            to.name,
            &fork[..fork.len().min(10)]
        ))
    })
}

/// 登録を外す（state=forget）。git に無いブランチの記録だけ（git にあるものは削除〔abandoned〕を使う）。
/// 子は default ブランチの下へ付け替える（分岐の時点はそのまま）。当たっている Epic・Change があれば断る。
pub fn forget(board: &Board, p: &Project, f: &Feature) -> Result<String, String> {
    crate::shared::with_shared(board, p, || {
        let p = board.get_project(p.id).map_err(e)?;
        let f = fresh(board, f)?;
        let repo = project_repo(&p)?;
        if branch_exists(&repo, &f.name) {
            return Err(format!(
                "{} は git にあるので、登録を外せません（使わないなら削除〔state=abandoned〕してください）",
                f.name
            ));
        }
        if p.trunk.as_deref() == Some(f.name.as_str()) {
            return Err(format!(
                "{} は今の default ブランチです。先に画面の Project の編集で default ブランチを変えてください",
                f.name
            ));
        }
        let (es, cs) = targeting_ids(board, &f)?;
        if !es.is_empty() || !cs.is_empty() {
            return Err(format!(
                "{} には動いている Epic（{}）か片付いていない Change（{}）があります。先に付け替えるか、中止・取り下げしてください",
                f.name,
                ids(&es),
                ids(&cs)
            ));
        }
        let trunk = ensure_trunk(board, &p)?;
        let kids: Vec<Feature> = board
            .list_features()
            .map_err(e)?
            .into_iter()
            .filter(|c| c.parent_id == Some(f.id))
            .collect();
        for k in &kids {
            board
                .set_feature_fork(k.id, Some(trunk.id), k.fork_rev.as_deref().unwrap_or(""))
                .map_err(e)?;
        }
        board.delete_feature(f.id).map_err(e)?;
        board
            .delete_meta(&format!("features.stale_trunk:{}", f.id))
            .map_err(e)?;
        let mut t = format!("{} の登録を外しました（git にはありませんでした）", f.name);
        if !kids.is_empty() {
            t.push_str(&format!(
                "。子 {} の分岐元を {} にしました（親の候補は feature_migrate で見られます）",
                kids.iter()
                    .map(|k| k.name.clone())
                    .collect::<Vec<_>>()
                    .join("・"),
                trunk.name
            ));
        }
        Ok(t)
    })
}

/// 移行の計画の 1 項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrateStep {
    /// default ブランチを変える（今のものが git に無い）
    SetDefault(String),
    /// git に無い default の記録の登録を外す
    Forget(String),
    /// 手元にあるのに削除になっているブランチを作業中に戻す
    Reopen(String),
    /// 分岐元を付け替える（ブランチ・新しい分岐元）
    Reparent(String, String),
}

/// 手元のブランチの包含関係から、親の候補を出す（`f` の先頭の祖先になっている、ほかのブランチのうち最も近いもの）。
/// 候補が無ければ default ブランチ。
fn parent_candidate(repo: &Repo, name: &str, others: &[String], default: &str) -> String {
    let Some(head) = repo.try_rev(&format!("refs/heads/{name}")) else {
        return default.to_string();
    };
    let heads: Vec<(String, String)> = others
        .iter()
        .filter(|o| o.as_str() != name)
        .filter_map(|o| {
            repo.try_rev(&format!("refs/heads/{o}"))
                .map(|h| (o.clone(), h))
        })
        .filter(|(_, h)| *h != head && repo.is_ancestor(h, &head).unwrap_or(false))
        .collect();
    // 最も近い: ほかの候補のどれの祖先でもないもの
    heads
        .iter()
        .find(|(_, h)| {
            !heads
                .iter()
                .any(|(_, h2)| h2 != h && repo.is_ancestor(h, h2).unwrap_or(false))
        })
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| default.to_string())
}

/// 移行（`feature_migrate`）。今の記録と手元のブランチから直す計画を作り、`apply` なら行って共有の印に書く。
/// 計画と結果の文を返す。
pub fn migrate(board: &Board, p: &Project, apply: bool) -> Result<String, String> {
    crate::shared::with_shared(board, p, || {
        let p = board.get_project(p.id).map_err(e)?;
        let repo = project_repo(&p)?;
        let mut steps = vec![];
        // 1. default ブランチ
        let default = match &p.trunk {
            Some(t) if branch_exists(&repo, t) => t.clone(),
            _ => {
                let t = ["main", "master"]
                    .into_iter()
                    .find(|b| branch_exists(&repo, b))
                    .map(str::to_string)
                    .or_else(|| repo.current_branch())
                    .ok_or("default ブランチにできるブランチが git にありません")?;
                steps.push(MigrateStep::SetDefault(t.clone()));
                t
            }
        };
        let rows = board.project_features(p.id).map_err(e)?;
        // 2. git に無い default の記録
        for f in rows.iter().filter(|f| f.is_trunk() && f.name != default) {
            if !branch_exists(&repo, &f.name) {
                steps.push(MigrateStep::Forget(f.name.clone()));
            }
        }
        // 3. 手元にあるのに削除になっているもの（名前を変えずに削除になった、手元に無かったもの）
        for f in rows.iter().filter(|f| {
            f.state == FeatureState::Abandoned
                && f.canceled_from.is_none()
                && !f.name.starts_with("canceled/")
                && branch_exists(&repo, &f.name)
        }) {
            steps.push(MigrateStep::Reopen(f.name.clone()));
        }
        // 4. 分岐元の候補
        let active: Vec<String> = rows
            .iter()
            .filter(|f| {
                !f.is_trunk()
                    && (matches!(f.state, FeatureState::Open | FeatureState::InReview)
                        || steps.contains(&MigrateStep::Reopen(f.name.clone())))
                    && branch_exists(&repo, &f.name)
            })
            .map(|f| f.name.clone())
            .collect();
        for name in &active {
            let cand = parent_candidate(&repo, name, &active, &default);
            let cur = rows
                .iter()
                .find(|f| &f.name == name)
                .and_then(|f| f.parent_id)
                .and_then(|id| rows.iter().find(|x| x.id == id))
                .map(|x| x.name.clone());
            if cur.as_deref() != Some(cand.as_str()) {
                steps.push(MigrateStep::Reparent(name.clone(), cand));
            }
        }
        // 包含（中身がほかのブランチに入りきっている）
        let contained: Vec<String> = active
            .iter()
            .filter_map(|n| {
                let h = repo.try_rev(&format!("refs/heads/{n}"))?;
                let g = active.iter().find(|g| {
                    *g != n
                        && repo
                            .try_rev(&format!("refs/heads/{g}"))
                            .is_some_and(|gh| gh != h && repo.is_ancestor(&h, &gh).unwrap_or(false))
                })?;
                Some(format!("{n} → {g}"))
            })
            .collect();
        let line = |s: &MigrateStep| match s {
            MigrateStep::SetDefault(t) => format!(
                "default ブランチを {} から {t} にする（今のものは git にありません）",
                p.trunk.as_deref().unwrap_or("（未設定）")
            ),
            MigrateStep::Forget(n) => {
                format!("git に無い default の記録 {n} の登録を外す（子は default の下へ）")
            }
            MigrateStep::Reopen(n) => format!("手元にある {n} を、削除から作業中に戻す"),
            MigrateStep::Reparent(n, to) => {
                format!("{n} の分岐元を {to} にする（手元のブランチの包含関係からの候補）")
            }
        };
        let mut text = format!(
            "Project {} の移行の計画（共有の印: {}）:",
            p.name,
            repo.shared_path()
                .map(|x| x.display().to_string())
                .unwrap_or_default()
        );
        if steps.is_empty() {
            text.push_str("\n- 直すところはありません");
        }
        for s in &steps {
            text.push_str(&format!("\n- {}", line(s)));
        }
        if !contained.is_empty() {
            text.push_str(&format!(
                "\n中身がほかのブランチに入りきっているもの（左が右に入っている。マージされたようです。要らなければ削除）: {}",
                contained.join("・")
            ));
        }
        if !apply {
            text.push_str("\nこれは計画です（何も変えていません）。人間に見せて承諾を得てから apply=true で行います。分岐元の候補が違うものは、行った後に feature_update(parent=…) で直せます");
            return Ok(text);
        }
        let mut done = vec![];
        for s in &steps {
            let r = match s {
                MigrateStep::SetDefault(t) => board
                    .set_project_branching(
                        p.id,
                        Some(t),
                        p.trunk_merge,
                        p.pr_merge_method,
                        &p.merge_test,
                    )
                    .map_err(e)
                    .and_then(|_| {
                        let p2 = board.get_project(p.id).map_err(e)?;
                        ensure_trunk(board, &p2).map(|_| "済".to_string())
                    }),
                MigrateStep::Forget(n) => {
                    let p2 = board.get_project(p.id).map_err(e)?;
                    find(board, &p2, n).and_then(|f| forget(board, &p2, &f))
                }
                MigrateStep::Reopen(n) => find(board, &p, n).and_then(|f| {
                    board
                        .set_feature_state_raw(f.id, FeatureState::Open)
                        .map_err(e)
                        .map(|_| "済".to_string())
                }),
                MigrateStep::Reparent(n, to) => {
                    find(board, &p, n).and_then(|f| reparent(board, &p, &f, to))
                }
            };
            done.push(match r {
                Ok(_) => format!("\n- 済: {}", line(s)),
                Err(why) => format!("\n- できませんでした: {}（{why}）", line(s)),
            });
        }
        text.push_str("\n行った結果:");
        for d in done {
            text.push_str(&d);
        }
        text.push_str("\n結果は共有の印に書きました。ほかのアカウントの ccc2 は、次の見回り（1 分ごと）で取り込みます");
        Ok(text)
    })
}

/// PR の URL・番号を記録する（番号は共有の印にも書く）。
pub fn set_pr(
    board: &Board,
    p: &Project,
    f: &Feature,
    url: Option<&str>,
    number: Option<i64>,
) -> Result<(), String> {
    crate::shared::with_shared(board, p, || {
        board.set_feature_pr(f.id, url, number).map_err(e)
    })
}
